/* Native runtime for the Wang Cranelift AOT backend.
 *
 * The generated object owns control flow and calls these C helpers for
 * strings, printing and optional hot-plugin bootstrap. Keep this file
 * dependency-free so every target only needs a C compiler/linker driver.
 */
/* Terminate even a partial Io.Print before a test status. The CLI removes
 * this private RS + label + newline only next to a verified result row. */
#define WANG_TEST_ROW "\036wang-test/1\ntest "

/* Fixed private layout shared with the generated continuation ABI. Targets
 * are authenticated captures; the immutable selector uses two bits per PC. */
#define WANG_RESUME_SITES 8
#define WANG_RESUME_CAPTURES 4
#define WANG_RESUME_SPILLS 12
#define WANG_RESUME_FRAME_SLOTS (WANG_RESUME_CAPTURES + WANG_RESUME_SPILLS + 2)
#define WANG_RESUME_SELECTOR_BITS (2 * WANG_RESUME_SITES)
#define WANG_RESUME_SLOT(layout, pc) (((layout) >> (2 * ((pc) - 1))) & 3u)
#define WANG_RESUME_TASK_MASK(layout) (((layout) >> WANG_RESUME_SELECTOR_BITS) & 15u)
#define WANG_RESUME_TRIP_BITS 4
#define WANG_RESUME_MAX_TRIPS 8
#define WANG_RESUME_TRIPS(layout) (((layout) >> (WANG_RESUME_SELECTOR_BITS + WANG_RESUME_CAPTURES)) & 15u)
#define WANG_RESUME_ALT_PC_SHIFT (WANG_RESUME_SELECTOR_BITS + WANG_RESUME_CAPTURES + WANG_RESUME_TRIP_BITS)
#define WANG_RESUME_ALT_PC(layout) (((layout) >> WANG_RESUME_ALT_PC_SHIFT) & 15u)
#define WANG_RESUME_ALT_SLOT_SHIFT (WANG_RESUME_ALT_PC_SHIFT + 4)
#define WANG_RESUME_ALT_SLOT(layout) (((layout) >> WANG_RESUME_ALT_SLOT_SHIFT) & 3u)
#define WANG_RESUME_SCHEDULE_SHIFT (WANG_RESUME_ALT_SLOT_SHIFT + 2)
#define WANG_RESUME_SCHEDULE(layout) (((layout) >> WANG_RESUME_SCHEDULE_SHIFT) & 255u)
#define WANG_RESUME_LAYOUT_BITS (WANG_RESUME_SCHEDULE_SHIFT + WANG_RESUME_MAX_TRIPS)
#define WANG_RESUME_PRODUCED_DEADLINE (1ull << WANG_RESUME_LAYOUT_BITS)
#define WANG_RESUME_DEADLINE_SLOT (WANG_RESUME_CAPTURES + WANG_RESUME_SPILLS - 1)
static int wang_resume_has_edge(unsigned long long edges, long long sites, long long from, long long to) {
    if (from < 1 || from > sites || to < from || to > sites) return 0;
    return (int)((edges >> ((from - 1) * WANG_RESUME_SITES + to - 1)) & 1u);
}

static int wang_resume_valid_plan(long long sites, unsigned long long layout, unsigned long long edges) {
    if (sites < 1 || sites > WANG_RESUME_SITES || (layout >> WANG_RESUME_LAYOUT_BITS)) return 0;
    if (WANG_RESUME_TRIPS(layout) > WANG_RESUME_MAX_TRIPS) return 0;
    unsigned alternate_pc = (unsigned)WANG_RESUME_ALT_PC(layout);
    unsigned alternate_slot = (unsigned)WANG_RESUME_ALT_SLOT(layout);
    unsigned schedule = (unsigned)WANG_RESUME_SCHEDULE(layout);
    if (alternate_pc == 1 || alternate_pc > (unsigned)sites
        || (!alternate_pc && (alternate_slot || schedule))) return 0;
    unsigned selectors = (unsigned)layout & ((1u << WANG_RESUME_SELECTOR_BITS) - 1);
    if (selectors >> (sites * 2)) return 0;
    unsigned mask = (unsigned)WANG_RESUME_TASK_MASK(layout);
    unsigned visited = 1;
    unsigned repeat_pc = 0;
    const unsigned columns = (1u << sites) - 1;
    for (long long pc = 1; pc <= WANG_RESUME_SITES; ++pc) {
        unsigned row = (unsigned)(edges >> ((pc - 1) * WANG_RESUME_SITES)) & ((1u << WANG_RESUME_SITES) - 1);
        if (pc > sites) {
            if (row) return 0;
            continue;
        }
        if (!(mask & (1u << WANG_RESUME_SLOT(selectors, pc)))) return 0;
        unsigned current = 1u << (pc - 1);
        if (row & current) {
            row &= ~current;
            if (repeat_pc || !row || WANG_RESUME_TRIPS(layout) == 0) return 0;
            repeat_pc = (unsigned)pc;
        }
        if (!(visited & current) || (row & ~(columns & ~((1u << pc) - 1)))) return 0;
        visited |= row;
    }
    if ((repeat_pc != 0) != (WANG_RESUME_TRIPS(layout) != 0)) return 0;
    if (alternate_pc) {
        unsigned trips = (unsigned)WANG_RESUME_TRIPS(layout);
        if (alternate_pc != repeat_pc || trips < 2) return 0;
        unsigned live = (1u << trips) - 1u;
        /* Zero is the existing parity descriptor. Explicit schedules visit
         * both captures and have no bits beyond the checked trip range. */
        if ((schedule & ~live) || schedule == live) return 0;
        if (!(mask & (1u << alternate_slot))
            || alternate_slot == WANG_RESUME_SLOT(layout, alternate_pc)) return 0;
    }
    return 1;
}

/* The repeat winner consumes one unit before deciding where to park; entry
 * has not consumed any units. No frame can be on both target lists. */
static unsigned wang_resume_selected_slot(unsigned long long layout, unsigned pc, unsigned remaining) {
    if (WANG_RESUME_ALT_PC(layout) == pc) {
        unsigned schedule = (unsigned)WANG_RESUME_SCHEDULE(layout);
        unsigned iteration = (unsigned)WANG_RESUME_TRIPS(layout) - 1u - remaining;
        if (((schedule ? schedule : 0xaau) >> iteration) & 1u) {
            return WANG_RESUME_ALT_SLOT(layout);
        }
    }
    return WANG_RESUME_SLOT(layout, pc);
}

static int wang_resume_distinct(unsigned long long layout, long long a0, long long a1,
                                long long a2, long long a3) {
    unsigned pc = (unsigned)WANG_RESUME_ALT_PC(layout);
    if (!pc) return 1;
    const long long captures[WANG_RESUME_CAPTURES] = {a0, a1, a2, a3};
    return captures[WANG_RESUME_SLOT(layout, pc)] != captures[WANG_RESUME_ALT_SLOT(layout)];
}

static int wang_resume_can_park(unsigned long long edges, long long sites, long long from,
                                long long to, unsigned *remaining) {
    if (!wang_resume_has_edge(edges, sites, from, to)) return 0;
    if (from == to) {
        if (*remaining == 0) return 0;
        --*remaining;
    }
    return 1;
}
#if defined(WANG_FREESTANDING)
/* Freestanding build for the in-tree PE linker: NO CRT headers, no libc
 * references. Only the Win32 kernel32 primitives listed below are imported.
 * This branch covers the hello-scale native subset; unused runtime surface is
 * defined as a no-op stub so the linker can resolve every declared symbol.
 */
typedef unsigned char fs_u8;
typedef unsigned int fs_u32;
typedef int fs_i32;
typedef long long fs_i64;
typedef unsigned long long fs_u64;
typedef fs_u64 fs_size_t;
typedef void *fs_ptr;
typedef const void *fs_cptr;
typedef void *fs_handle;
typedef unsigned long fs_dword;
typedef int fs_bool;

/* Minimal kernel32 prototypes (no <windows.h>). x64 calls ignore convention. */
extern fs_handle GetStdHandle(fs_dword nStdHandle);
extern fs_bool WriteFile(fs_handle h, fs_cptr buf, fs_dword len, fs_dword *written, fs_ptr overlapped);
extern fs_ptr VirtualAlloc(fs_ptr addr, fs_size_t size, fs_dword alloc_type, fs_dword protect);
extern fs_bool VirtualFree(fs_ptr addr, fs_size_t size, fs_dword free_type);
extern fs_dword GetEnvironmentVariableA(fs_cptr name, fs_ptr buf, fs_dword size);
extern fs_dword GetCurrentDirectoryA(fs_dword size, fs_ptr buf);
extern fs_bool DeleteFileA(fs_cptr name);
extern void GetSystemTimeAsFileTime(fs_ptr ft);
extern fs_bool QueryPerformanceCounter(fs_i64 *count);
extern fs_bool QueryPerformanceFrequency(fs_i64 *frequency);
extern void Sleep(fs_dword ms);
extern void ExitProcess(fs_u32 code);
extern fs_handle LoadLibraryA(fs_cptr name);
extern fs_ptr GetProcAddress(fs_handle module, fs_cptr name);

#define FS_STD_OUTPUT ((fs_dword)0xFFFFFFF5) /* -11 */
#define FS_STD_ERROR ((fs_dword)0xFFFFFFF4)  /* -12 */
#define FS_MEM_COMMIT 0x1000
#define FS_MEM_RESERVE 0x2000
#define FS_PAGE_READWRITE 4
#define FS_MEM_RELEASE 0x8000

static fs_ptr fs_arena = 0;
static fs_size_t fs_arena_len = 0;
static fs_size_t fs_arena_used = 0;

/* Runtime allocation statistics. Enabled by WANG_AOT_MEMSTATS=1; reported
 * once at process exit on stderr. Counters are process-global; the
 * freestanding model runs a single main thread (worker tasks are stubs). */
static fs_u64 fs_stat_alloc_n = 0;
static fs_u64 fs_stat_alloc_bytes = 0;
static fs_u64 fs_stat_free_n = 0;
static fs_u64 fs_stat_free_bytes = 0;
static fs_u64 fs_stat_cur = 0;
static fs_u64 fs_stat_peak = 0;

/* MSVC emits a reference to `_fltused` in any object that touches floating
 * point; the freestanding link has no CRT to supply the symbol, so define it
 * here. */
int _fltused = 0;

/* The PE linker normally synthesizes `__ImageBase` as the module-base anchor
 * for absolute/base relocations. The in-tree freestanding link has no linker
 * to emit it, so provide a defined symbol here; internal resolution binds the
 * reference to this address. */
char __ImageBase = 0;

/* `__chkstk`/`_chkstk` (the >4 KiB frame guard-page probe intrinsic) are
 * assembled from `chkstk.asm` and merged into the freestanding runtime
 * object at build time; see that file for the Win64 probe contract. */

static void fs_record_alloc(fs_size_t n) {
    fs_stat_alloc_n += 1;
    fs_stat_alloc_bytes += n;
    fs_stat_cur += n;
    if (fs_stat_peak < fs_stat_cur) {
        fs_stat_peak = fs_stat_cur;
    }
}

static void fs_record_free(fs_size_t n) {
    fs_stat_free_n += 1;
    fs_stat_free_bytes += n;
    if (fs_stat_cur >= n) {
        fs_stat_cur -= n;
    } else {
        fs_stat_cur = 0;
    }
}

/* Per-allocation header kept immediately before the payload. Freed blocks
 * are threaded onto a free-list so storage released when a concat reuses its
 * left operand can be handed back to a later allocation instead of being
 * retained in the bump arena forever. Objects (WangStr) and byte buffers are
 * kept on separate lists: their aligned payload sizes differ (24B struct vs
 * small byte buffers) and mixing them in one size-class bucket let a struct be
 * handed out for a buffer write (or vice versa), writing past the smaller
 * payload and corrupting the neighboring header. The header carries the kind
 * tag so `free` returns the block to the correct list. */
typedef struct FsHdr {
    fs_size_t size; /* aligned payload size */
    int kind;       /* 0 = WangStr object, 1 = byte buffer */
    struct FsHdr *next;
} FsHdr;

#define FS_FREELIST_CLASSES 5
static FsHdr *fs_obj_list = 0;
static FsHdr *fs_buf_list[FS_FREELIST_CLASSES] = {0};
static fs_size_t fs_bucket_max(int c);

static int fs_size_class(fs_size_t n) {
    if (n <= 32u) {
        return 0;
    }
    if (n <= 64u) {
        return 1;
    }
    if (n <= 128u) {
        return 2;
    }
    if (n <= 256u) {
        return 3;
    }
    return 4;
}

static fs_ptr fs_alloc_raw_unlocked(fs_size_t n, int kind) {
    n = (n + 15u) & ~(fs_size_t)15u;
    int c0 = fs_size_class(n);
    if (kind == 1 && c0 < FS_FREELIST_CLASSES - 1) {
        n = fs_bucket_max(c0);
    }
    FsHdr *h = 0;
    if (kind == 0) {
        h = fs_obj_list;
        if (h != 0) {
            fs_obj_list = h->next;
            fs_record_alloc(n);
            return (fs_ptr)(h + 1);
        }
    } else {
        int c = fs_size_class(n);
        h = fs_buf_list[c];
        if (h != 0) {
            fs_buf_list[c] = h->next;
            fs_record_alloc(n);
            return (fs_ptr)(h + 1);
        }
    }
    fs_size_t need = sizeof(FsHdr) + n;
    if (fs_arena_used + need > fs_arena_len) {
        fs_size_t want = fs_arena_len == 0 ? 65536u : fs_arena_len * 2u;
        while (want < fs_arena_used + need) {
            want *= 2u;
        }
        fs_ptr block = VirtualAlloc(0, want, FS_MEM_COMMIT | FS_MEM_RESERVE, FS_PAGE_READWRITE);
        if (block == 0) {
            return 0;
        }
        fs_arena = block;
        fs_arena_len = want;
        fs_arena_used = 0;
    }
    h = (FsHdr *)((fs_u8 *)fs_arena + fs_arena_used);
    fs_arena_used += need;
    h->size = n;
    h->kind = kind;
    h->next = 0;
    fs_record_alloc(need);
    return (fs_ptr)(h + 1);
}

static void fs_free_unlocked(fs_ptr ptr) {
    if (ptr == 0) {
        return;
    }
    FsHdr *h = ((FsHdr *)ptr) - 1;
    if (h->kind == 0) {
        h->next = fs_obj_list;
        fs_obj_list = h;
    } else {
        int c = fs_size_class(h->size);
        /* Bucket 4 holds unbounded large buffers; those are not recycled. */
        if (c < FS_FREELIST_CLASSES - 1) {
            h->next = fs_buf_list[c];
            fs_buf_list[c] = h;
        }
    }
    fs_record_free(sizeof(FsHdr) + h->size);
}

/* The bump arena + free lists are process-global state, so worker threads
 * (`wang func`) racing on allocation corrupted it and crashed on the second
 * tick. Serialize allocation with a kernel32 spin lock; the critical sections
 * here are a handful of pointer writes, so spinning beats a mutex. */
/* kernel32 exports the critical-section pair on x64 (the Interlocked*
 * intrinsics are inlined by MSVC and not exported, which is what tripped
 * STATUS_ENTRYPOINT_NOT_FOUND). 64 bytes covers RTL_CRITICAL_SECTION. */
extern void InitializeCriticalSection(fs_ptr cs);
extern void EnterCriticalSection(fs_ptr cs);
extern void LeaveCriticalSection(fs_ptr cs);

static fs_u64 fs_heap_cs[8];

static void fs_heap_enter(void) {
    static volatile fs_i32 ready = 0;
    if (ready == 0) {
        InitializeCriticalSection(fs_heap_cs);
        ready = 1;
    }
    EnterCriticalSection(fs_heap_cs);
}

static void fs_heap_leave(void) {
    LeaveCriticalSection(fs_heap_cs);
}

static fs_ptr fs_alloc_raw(fs_size_t n, int kind) {
    fs_heap_enter();
    fs_ptr p = fs_alloc_raw_unlocked(n, kind);
    fs_heap_leave();
    return p;
}

static void fs_free(fs_ptr ptr) {
    fs_heap_enter();
    fs_free_unlocked(ptr);
    fs_heap_leave();
}
/* Shared heap entry points used by runtime_types.c: the types-side strings
 * and containers allocate on the same free-list arena as the fs side, so
 * temporaries released back here are recycled by a later allocation instead
 * of being retained in a second bump arena forever. */
void *wang_rt_alloc(fs_size_t size) {
    return fs_alloc_raw(size, 1);
}

void wang_rt_free(void *ptr) {
    fs_free(ptr);
}

/* Release a string handle back to the shared free-list: a string owns two
 * blocks (the WangStr/TWangStr header and its separate byte buffer), so both
 * must be returned or the buffer leaks for every released temporary. Layout
 * on both sides is data@0, len@8, cap@16, so the first slot reads the buffer.
 * Container handles (WangObj/Seq/Map) must NOT go through this path. */
void wang_rt_free_str(void *ptr) {
    if (ptr == 0) {
        return;
    }
    char **slot = (char **)ptr;
    char *data = *slot;
    if (data != 0) {
        fs_free(data);
    }
    fs_free(ptr);
}


/* Payload size every recycled buffer in bucket `c` is trimmed up to: all
 * blocks in a bucket then share one size, so a reused block can never hand
 * out a payload smaller than the next allocation writes into. Bucket 4 has
 * no fixed max and is bump-only. */
static fs_size_t fs_bucket_max(int c) {
    switch (c) {
        case 0: return 32u;
        case 1: return 64u;
        case 2: return 128u;
        case 3: return 256u;
        default: return 0u;
    }
}

static void *wang_memcpy(void *dst, const void *src, fs_size_t n) {
    fs_u8 *d = (fs_u8 *)dst;
    const fs_u8 *s = (const fs_u8 *)src;
    for (fs_size_t i = 0; i < n; ++i) {
        d[i] = s[i];
    }
    return dst;
}

static void wang_memset(void *dst, int c, fs_size_t n) {
    fs_u8 *d = (fs_u8 *)dst;
    for (fs_size_t i = 0; i < n; ++i) {
        d[i] = (fs_u8)c;
    }
}

static fs_size_t wang_strlen(const char *s) {
    fs_size_t n = 0;
    while (s[n] != '\0') {
        ++n;
    }
    return n;
}

static void fs_write_to(fs_dword handle, const char *ptr, fs_size_t len) {
    if (ptr == 0 || len == 0) {
        return;
    }
    fs_handle h = GetStdHandle(handle);
    fs_dword written = 0;
    WriteFile(h, ptr, (fs_dword)len, &written, 0);
}

static void fs_write(const char *ptr, fs_size_t len) {
    fs_write_to(FS_STD_OUTPUT, ptr, len);
}

static void fs_format_u64(char *buf, fs_size_t *pos, fs_size_t cap, fs_u64 v) {
    char tmp[24];
    fs_size_t t = 0;
    if (v == 0) {
        tmp[t++] = '0';
    }
    while (v > 0 && t < sizeof(tmp)) {
        tmp[t++] = (char)('0' + (unsigned)(v % 10));
        v /= 10;
    }
    while (t > 0 && *pos < cap) {
        buf[(*pos)++] = tmp[--t];
    }
}

static void fs_report_memstats(void) {
    char buf[320];
    fs_size_t pos = 0;
    static const char *const kAllocN = "wang-memstats alloc_n=";
    static const char *const kAllocB = " alloc_bytes=";
    static const char *const kFreeN = " free_n=";
    static const char *const kFreeB = " free_bytes=";
    static const char *const kCur = " cur_bytes=";
    static const char *const kPeak = " peak_bytes=";
    for (const char *p = kAllocN; *p && pos < sizeof(buf);) buf[pos++] = *p++;
    fs_format_u64(buf, &pos, sizeof(buf), fs_stat_alloc_n);
    for (const char *p = kAllocB; *p && pos < sizeof(buf);) buf[pos++] = *p++;
    fs_format_u64(buf, &pos, sizeof(buf), fs_stat_alloc_bytes);
    for (const char *p = kFreeN; *p && pos < sizeof(buf);) buf[pos++] = *p++;
    fs_format_u64(buf, &pos, sizeof(buf), fs_stat_free_n);
    for (const char *p = kFreeB; *p && pos < sizeof(buf);) buf[pos++] = *p++;
    fs_format_u64(buf, &pos, sizeof(buf), fs_stat_free_bytes);
    for (const char *p = kCur; *p && pos < sizeof(buf);) buf[pos++] = *p++;
    fs_format_u64(buf, &pos, sizeof(buf), fs_stat_cur);
    for (const char *p = kPeak; *p && pos < sizeof(buf);) buf[pos++] = *p++;
    fs_format_u64(buf, &pos, sizeof(buf), fs_stat_peak);
    if (pos < sizeof(buf)) buf[pos++] = '\n';
    fs_write_to(FS_STD_ERROR, buf, pos);
}

typedef struct WangStr {
    char *data;
    fs_size_t len;
    fs_size_t cap; /* usable bytes in `data`, excluding the trailing NUL */
    fs_size_t owner_len;
    struct WangStr *owner;
} WangStr;

#else
#define _CRT_SECURE_NO_WARNINGS 1
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <math.h>
#if defined(_WIN32)
#include <windows.h>
#include <fcntl.h>
#include <io.h>
#else
#include <pthread.h>
#include <stdatomic.h>
#include <time.h>
#include <unistd.h>
#include <dlfcn.h>
#endif

/* stdout/stderr are put in binary mode once so a literal `\n` reaches the
 * pipe/console as LF bytes instead of being translated to CRLF by the C
 * runtime text mode, matching the interpreter's raw-byte output. */
#if defined(_WIN32)
static int rt_std_mode_set = 0;
static void rt_set_std_binary(void) {
    if (rt_std_mode_set) {
        return;
    }
    rt_std_mode_set = 1;
    _setmode(_fileno(stdout), _O_BINARY);
    _setmode(_fileno(stderr), _O_BINARY);
}
#else
static void rt_set_std_binary(void) {}
#endif

typedef struct WangStr {
    char *data;
    size_t len;
    size_t cap; /* usable bytes in `data`, excluding the trailing NUL */
    size_t owner_len;
    struct WangStr *owner;
} WangStr;

/* Runtime allocation statistics (CRT branch). Reported at exit on stderr when
 * WANG_AOT_MEMSTATS=1. Counters are guarded by the runtime's own mutexes on
 * the channel/task paths; string values in the current single-threaded main
 * flow need no extra lock. */
static uint64_t rt_stat_alloc_n = 0;
static uint64_t rt_stat_alloc_bytes = 0;
static uint64_t rt_stat_free_n = 0;
static uint64_t rt_stat_free_bytes = 0;
static uint64_t rt_stat_cur = 0;
static uint64_t rt_stat_peak = 0;
static int rt_atexit_registered = 0;
static void rt_report_memstats(void);

static void rt_record_alloc(size_t n) {
    rt_stat_alloc_n += 1;
    rt_stat_alloc_bytes += n;
    rt_stat_cur += n;
    if (rt_stat_peak < rt_stat_cur) {
        rt_stat_peak = rt_stat_cur;
    }
    if (!rt_atexit_registered) {
        rt_atexit_registered = 1;
        atexit(rt_report_memstats);
    }
}

static void rt_record_free(size_t n) {
    rt_stat_free_n += 1;
    rt_stat_free_bytes += n;
    if (rt_stat_cur >= n) {
        rt_stat_cur -= n;
    } else {
        rt_stat_cur = 0;
    }
}

static void rt_report_memstats(void) {
    if (getenv("WANG_AOT_MEMSTATS") == NULL) {
        return;
    }
    fprintf(stderr,
            "wang-memstats alloc_n=%llu alloc_bytes=%llu free_n=%llu "
            "free_bytes=%llu cur_bytes=%llu peak_bytes=%llu\n",
            (unsigned long long)rt_stat_alloc_n,
            (unsigned long long)rt_stat_alloc_bytes,
            (unsigned long long)rt_stat_free_n,
            (unsigned long long)rt_stat_free_bytes,
            (unsigned long long)rt_stat_cur,
            (unsigned long long)rt_stat_peak);
}

#endif /* WANG_FREESTANDING */

#if defined(_WIN32) && (defined(_M_X64) || defined(__x86_64__))
/* Borrow text for this call only. Use the same byte sink in the standalone
 * PE and hosted Win64 builds; normal stderr output is not a test failure. */
void wang_eprintln_str(const WangStr *s) {
    if (!s) return;
#if defined(WANG_FREESTANDING)
    fs_handle err = GetStdHandle(FS_STD_ERROR);
    if (!err || err == (fs_handle)(fs_i64)-1) return;
#else
    HANDLE err = GetStdHandle(STD_ERROR_HANDLE);
    if (!err || err == INVALID_HANDLE_VALUE) return;
#endif
    unsigned long written = 0;
    unsigned long long at = 0;
    while (at < s->len) {
        unsigned long long left = s->len - at;
        unsigned long count = left > 65536 ? 65536 : (unsigned long)left;
        if (!WriteFile(err, s->data + at, count, &written, 0)
            || written == 0 || written > count) return;
        at += written;
    }
    WriteFile(err, "\n", 1, &written, 0);
}
#endif

/* Native pointer storage has independent ownership. Never put these buffers
 * on the Wang object free list, or dereference an untrusted address to find
 * an allocator header. Both runtime flavours use the same checks. */
#if defined(WANG_FREESTANDING)
typedef fs_size_t PtrSize;
typedef fs_i64 PtrInt;
extern fs_handle GetProcessHeap(void);
extern fs_ptr HeapAlloc(fs_handle heap, fs_dword flags, fs_size_t size);
extern fs_ptr HeapReAlloc(fs_handle heap, fs_dword flags, fs_ptr p, fs_size_t size);
extern fs_bool HeapFree(fs_handle heap, fs_dword flags, fs_ptr p);
extern fs_dword GetLastError(void);
extern fs_bool FreeLibrary(fs_handle module);
extern void AcquireSRWLockExclusive(fs_ptr lock);
extern void ReleaseSRWLockExclusive(fs_ptr lock);
static fs_ptr ptr_lock; /* SRWLOCK_INIT = 0; safe even on concurrent first use */
static void ptr_enter(void) { AcquireSRWLockExclusive(&ptr_lock); }
static void ptr_leave(void) { ReleaseSRWLockExclusive(&ptr_lock); }
static void *ptr_zero(PtrSize n) { return HeapAlloc(GetProcessHeap(), 8 /* HEAP_ZERO_MEMORY */, n); }
static void ptr_release(void *p) { HeapFree(GetProcessHeap(), 0, p); }
static void ptr_err_text(const char *s) { fs_write_to(FS_STD_ERROR, s, wang_strlen(s)); }
static void ptr_exit(void) { ExitProcess(1); }
#define ptr_copy wang_memcpy
#define ptr_strlen wang_strlen
#else
typedef size_t PtrSize;
typedef int64_t PtrInt;
#if defined(_WIN32)
static SRWLOCK ptr_lock = SRWLOCK_INIT;
static void ptr_enter(void) { AcquireSRWLockExclusive(&ptr_lock); }
static void ptr_leave(void) { ReleaseSRWLockExclusive(&ptr_lock); }
#else
static pthread_mutex_t ptr_lock = PTHREAD_MUTEX_INITIALIZER;
static void ptr_enter(void) { pthread_mutex_lock(&ptr_lock); }
static void ptr_leave(void) { pthread_mutex_unlock(&ptr_lock); }
#endif
static void *ptr_zero(PtrSize n) { return calloc(1, n); }
static void ptr_release(void *p) { free(p); }
static void ptr_err_text(const char *s) { fputs(s, stderr); }
static void ptr_exit(void) { exit(1); }
#define ptr_copy memcpy
#define ptr_strlen strlen
#endif

static void ptr_error(const char *message) {
    ptr_err_text("wang: ");
    ptr_err_text(message);
    ptr_err_text("\n");
    ptr_exit();
}

typedef struct PtrRange {
    PtrSize base, size;
} PtrRange;

/* Sorted live ranges: one cached hit for tight loops, otherwise O(log n).
 * The lock protects both the cache and the index. As with external calls,
 * users must coordinate freeing a buffer with other threads accessing it. */
static PtrRange *ptr_ranges;
static PtrSize ptr_count, ptr_capacity, ptr_recent;

static PtrSize ptr_upper(PtrSize address) {
    PtrSize lo = 0, hi = ptr_count;
    while (lo < hi) {
        PtrSize mid = lo + (hi - lo) / 2;
        if (ptr_ranges[mid].base <= address) lo = mid + 1;
        else hi = mid;
    }
    return lo;
}

/* Remaining accessible bytes, or the maximum size for unowned FFI memory. */
static PtrSize ptr_remaining(PtrSize address) {
    PtrSize i = ptr_recent;
    if (i >= ptr_count || address - ptr_ranges[i].base >= ptr_ranges[i].size) {
        i = ptr_upper(address);
        if (i == 0) return ~(PtrSize)0;
        --i;
        if (address - ptr_ranges[i].base >= ptr_ranges[i].size) return ~(PtrSize)0;
        ptr_recent = i;
    }
    return ptr_ranges[i].size - (address - ptr_ranges[i].base);
}

void wang_ptr_check(void *p, PtrSize size) {
    if (!p) ptr_error("ptr.access: null pointer dereference");
    ptr_enter();
    PtrSize left = ptr_remaining((PtrSize)p);
    ptr_leave();
    if (size > left) ptr_error("[E_TRAP_BOUNDS] ptr.access: access out of bounds");
}

static int ptr_grow(void) {
    if (ptr_capacity > (~(PtrSize)0) / 2 / sizeof(PtrRange)) return 0;
    PtrSize cap = ptr_capacity ? ptr_capacity * 2 : 32;
    PtrSize bytes = cap * sizeof(PtrRange);
#if defined(WANG_FREESTANDING)
    void *next = ptr_ranges ? HeapReAlloc(GetProcessHeap(), 0, ptr_ranges, bytes) : ptr_zero(bytes);
#else
    void *next = realloc(ptr_ranges, bytes);
#endif
    if (!next) return 0;
    ptr_ranges = (PtrRange *)next;
    ptr_capacity = cap;
    return 1;
}

void *wang_ptr_alloc(PtrInt n) {
    if (n <= 0) ptr_error("ptr.alloc: size must be a positive integer");
    if ((unsigned long long)n > ((~(PtrSize)0 >> 1) - 15u)) ptr_error("ptr.alloc: out of memory");
    void *p = ptr_zero((PtrSize)n);
    if (!p) ptr_error("ptr.alloc: out of memory");
    ptr_enter();
    if (ptr_count == ptr_capacity && !ptr_grow()) {
        ptr_leave();
        ptr_release(p);
        ptr_error("ptr.alloc: out of memory");
        return 0;
    }
    PtrSize i = ptr_upper((PtrSize)p);
    for (PtrSize j = ptr_count; j > i; --j) ptr_ranges[j] = ptr_ranges[j - 1];
    ptr_ranges[i].base = (PtrSize)p;
    ptr_ranges[i].size = (PtrSize)n;
    ptr_recent = i;
    ++ptr_count;
    ptr_leave();
    return p;
}

void wang_ptr_free(void *p) {
    if (!p) ptr_error("ptr.free: null pointer");
    ptr_enter();
    PtrSize i = ptr_upper((PtrSize)p);
    if (!i || ptr_ranges[i-1].base != (PtrSize)p) {
        ptr_leave();
        ptr_error("ptr.free: pointer not owned by the allocator (double free or dangling)");
        return;
    }
    for (; i < ptr_count; ++i) ptr_ranges[i-1] = ptr_ranges[i];
    --ptr_count;
    ptr_leave();
    ptr_release(p);
}

void *wang_ptr_to_cstr(const WangStr *s) {
    PtrSize n = s ? s->len : 0;
    if (n >= (~(PtrSize)0 >> 1)) ptr_error("ptr.to_cstr: layout error");
    char *p = (char *)wang_ptr_alloc((PtrInt)(n + 1));
    if (n) ptr_copy(p, s->data, n);
    p[n] = 0;
    return p;
}

/* The interpreter reads at most 4096 bytes then uses from_utf8_lossy.
 * Stop earlier at the end of an owned buffer even when the NUL is missing. */
WangStr *wang_str_new(const char *ptr, PtrSize len);
WangStr *wang_ptr_read_cstr(const char *p) {
    if (!p) ptr_error("ptr.read_cstr: null pointer");
    char text[3 * 4096];
    PtrSize used = 0, i = 0;
    ptr_enter();
    PtrSize limit = ptr_remaining((PtrSize)p);
    if (limit > 4096) limit = 4096;
    const unsigned char *src = (const unsigned char *)p;
    while (i < limit && src[i]) {
        unsigned char c = src[i++];
        if (c < 128) {
            text[used++] = (char)c;
            continue;
        }
        int need = c < 0xc2 || c > 0xf4 ? -1 : c < 0xe0 ? 1 : c < 0xf0 ? 2 : 3;
        PtrSize start = i - 1;
        int lo = c == 0xe0 ? 0xa0 : c == 0xf0 ? 0x90 : 0x80;
        int hi = c == 0xed ? 0x9f : c == 0xf4 ? 0x8f : 0xbf;
        while (need > 0 && i < limit && src[i] >= lo && src[i] <= hi) {
            ++i;
            --need;
            lo = 0x80;
            hi = 0xbf;
        }
        if (!need) {
            while (start < i) text[used++] = p[start++];
        } else {
            text[used++] = (char)0xef;
            text[used++] = (char)0xbf;
            text[used++] = (char)0xbd;
        }
    }
    ptr_leave();
    WangStr *out = wang_str_new(text, used);
    if (!out) ptr_error("ptr.read_cstr: out of memory");
    return out;
}

/* UTF-16LE, at most 512 bytes like the VM. Snapshot only complete units,
 * without assuming alignment or reading past a terminator in foreign memory.
 * Each unit contributes at most 3 UTF-8 bytes (a pair produces 4 total). */
WangStr *wang_ptr_read_wide(const void *p) {
    if (!p) ptr_error("ptr.read_wide: null pointer");
    const unsigned char *src = (const unsigned char *)p;
    unsigned short w[256];
    PtrSize units = 0;
    ptr_enter();
    PtrSize limit = ptr_remaining((PtrSize)p) / 2;
    if (limit > 256) limit = 256;
    while (units < limit) {
        unsigned int u = src[2 * units] | (src[2 * units + 1] << 8);
        if (!u) break;
        w[units++] = (unsigned short)u;
    }
    ptr_leave();
    char text[3 * 256];
    PtrSize k = 0;
    for (PtrSize i = 0; i < units; i++) {
        unsigned short u = w[i];
        unsigned int cp;
        if (u >= 0xD800 && u <= 0xDBFF) {
            if (i + 1 < units && w[i + 1] >= 0xDC00 && w[i + 1] <= 0xDFFF) {
                cp = 0x10000 + (((unsigned int)(u - 0xD800)) << 10) + (w[i + 1] - 0xDC00);
                i++;
            } else {
                cp = 0xFFFD;
            }
        } else if (u >= 0xDC00 && u <= 0xDFFF) {
            cp = 0xFFFD;
        } else {
            cp = u;
        }
        if (cp <= 0x7Fu) {
            text[k++] = (char)cp;
        } else if (cp <= 0x7FFu) {
            text[k++] = (char)(0xC0 | (cp >> 6));
            text[k++] = (char)(0x80 | (cp & 0x3Fu));
        } else if (cp <= 0xFFFFu) {
            text[k++] = (char)(0xE0 | (cp >> 12));
            text[k++] = (char)(0x80 | ((cp >> 6) & 0x3Fu));
            text[k++] = (char)(0x80 | (cp & 0x3Fu));
        } else {
            text[k++] = (char)(0xF0 | (cp >> 18));
            text[k++] = (char)(0x80 | ((cp >> 12) & 0x3Fu));
            text[k++] = (char)(0x80 | ((cp >> 6) & 0x3Fu));
            text[k++] = (char)(0x80 | (cp & 0x3Fu));
        }
    }
    WangStr *out = wang_str_new(text, k);
    if (!out) ptr_error("ptr.read_wide: out of memory");
    return out;
}

/* Cache keys must outlive the caller: Ptr.Resolve may pass a temporary
 * string, unlike the static DLL names used in generated extern thunks. */
typedef struct PtrLibrary {
    struct PtrLibrary *next;
    void *handle;
    char name[1];
} PtrLibrary;
static PtrLibrary *ptr_libraries;

static void *ptr_find_library(const char *name) {
    for (PtrLibrary *lib = ptr_libraries; lib; lib = lib->next) {
        PtrSize n = 0;
        while (name[n] && name[n] == lib->name[n]) ++n;
        if (name[n] == lib->name[n]) return lib->handle;
    }
    return 0;
}

void *wang_ffi_resolve(const char *dll, const char *fn) {
    ptr_enter();
    void *h = ptr_find_library(dll);
    ptr_leave();
    if (!h) {
        /* Never hold the pointer lock while running platform loader hooks. */
#if defined(WANG_FREESTANDING) || defined(_WIN32)
        void *loaded = LoadLibraryA(dll);
#else
        void *loaded = dlopen(dll, RTLD_NOW | RTLD_LOCAL);
#endif
        if (!loaded) {
#if defined(WANG_FREESTANDING) || defined(_WIN32)
            unsigned long code = GetLastError();
#else
            const char *detail = dlerror();
#endif
            ptr_err_text("wang: ffi: cannot open library \"");
            ptr_err_text(dll);
            ptr_err_text("\": ");
#if defined(WANG_FREESTANDING)
            char number[32];
            PtrSize pos = 0;
            fs_format_u64(number, &pos, sizeof(number)-1, code);
            number[pos] = 0;
            ptr_err_text("os error ");
            ptr_err_text(number);
#elif defined(_WIN32)
            fprintf(stderr, "os error %lu", code);
#else
            ptr_err_text(detail ? detail : "unknown loader error");
#endif
            ptr_err_text(" (symbol: ");
            ptr_err_text(fn);
            ptr_err_text(")\n");
            ptr_exit();
        }
        PtrSize len = ptr_strlen(dll);
        if (len > ~(PtrSize)0 - sizeof(PtrLibrary)) ptr_error("ptr.resolve: name too long");
        PtrLibrary *entry = (PtrLibrary *)ptr_zero(sizeof(PtrLibrary) + len);
        if (!entry) ptr_error("ptr.resolve: out of memory");
        ptr_copy(entry->name, dll, len + 1);
        entry->handle = loaded;
        ptr_enter();
        h = ptr_find_library(dll);
        if (!h) {
            entry->next = ptr_libraries;
            ptr_libraries = entry;
            h = loaded;
            entry = 0;
        }
        ptr_leave();
        if (entry) {
            ptr_release(entry);
#if defined(WANG_FREESTANDING) || defined(_WIN32)
            FreeLibrary(loaded);
#else
            dlclose(loaded);
#endif
        }
    }
#if defined(WANG_FREESTANDING) || defined(_WIN32)
    void *p = (void *)GetProcAddress(h, fn);
#else
    void *p = dlsym(h, fn);
#endif
    if (!p) {
        ptr_err_text("wang: ffi: cannot resolve `");
        ptr_err_text(fn);
        ptr_err_text("` in library \"");
        ptr_err_text(dll);
        ptr_err_text("\"\n");
        ptr_exit();
    }
    return p;
}

static char *ptr_export_name(const WangStr *s) {
    if (!s || !s->data || !s->len) ptr_error("ptr.resolve: empty library or symbol");
    if (s->len >= (~(PtrSize)0 >> 1)) ptr_error("ptr.resolve: name too long");
    char *name = (char *)ptr_zero(s->len + 1);
    if (!name) ptr_error("ptr.resolve: out of memory");
    for (PtrSize i = 0; i < s->len; ++i) {
        if (!s->data[i]) ptr_error("ptr.resolve: embedded NUL in library or symbol");
        name[i] = s->data[i];
    }
    return name;
}

void *wang_ptr_resolve(const WangStr *dll, const WangStr *fn) {
    char *name = ptr_export_name(dll);
    char *symbol = ptr_export_name(fn);
    void *p = wang_ffi_resolve(name, symbol);
    ptr_release(symbol);
    ptr_release(name);
    return p;
}
#undef ptr_copy
#undef ptr_strlen

/* ---------------------------------------------------------------------
 * float -> string. This mirrors the interpreter's `format_float`
 * (crates/wang-core/src/value.rs) byte for byte, because AOT output must
 * match the interpreter verbatim:
 *
 *   NaN                -> "NaN"
 *   +/-Inf             -> "Inf" / "-Inf"
 *   integral, |v|<1e16 -> one fractional digit ("1.0", "-0.0")
 *   otherwise          -> shortest decimal that round-trips to the same
 *                         double, never exponential notation
 *
 * The freestanding lane has no CRT, so no snprintf("%g"): the exact decimal
 * expansion is built with a small big-integer and the shortest round-tripping
 * digit string is searched directly.
 * --------------------------------------------------------------------- */

#define RT_DEC_CAP 1024 /* max exact decimal digits of a finite double: 768 */
#define RT_BIG_LIMBS 96 /* 96*32 = 3072 bits > 5^1076 * 2^55 */

typedef struct {
    int n;
    unsigned int w[RT_BIG_LIMBS];
} rt_big;

static void rt_big_clear(rt_big *b) {
    int i;
    for (i = 0; i < RT_BIG_LIMBS; ++i) {
        b->w[i] = 0;
    }
    b->n = 0;
}

static void rt_big_set(rt_big *b, unsigned long long v) {
    rt_big_clear(b);
    b->w[0] = (unsigned int)(v & 0xFFFFFFFFu);
    b->w[1] = (unsigned int)(v >> 32);
    b->n = b->w[1] != 0 ? 2 : (b->w[0] != 0 ? 1 : 0);
}

static void rt_big_mul5(rt_big *b) {
    unsigned long long c = 0;
    int i;
    for (i = 0; i < b->n; ++i) {
        unsigned long long t = (unsigned long long)b->w[i] * 5u + c;
        b->w[i] = (unsigned int)(t & 0xFFFFFFFFu);
        c = t >> 32;
    }
    if (c != 0 && b->n < RT_BIG_LIMBS) {
        b->w[b->n++] = (unsigned int)c;
    }
}

static void rt_big_shl(rt_big *b, int bits) {
    int words, rem, i;
    if (bits <= 0 || b->n == 0) {
        return;
    }
    words = bits / 32;
    rem = bits % 32;
    if (words != 0) {
        if (b->n + words > RT_BIG_LIMBS) {
            return;
        }
        for (i = b->n - 1; i >= 0; --i) {
            b->w[i + words] = b->w[i];
        }
        for (i = 0; i < words; ++i) {
            b->w[i] = 0;
        }
        b->n += words;
    }
    if (rem != 0) {
        unsigned long long c = 0;
        for (i = 0; i < b->n; ++i) {
            unsigned long long t = ((unsigned long long)b->w[i] << rem) | c;
            b->w[i] = (unsigned int)(t & 0xFFFFFFFFu);
            c = t >> 32;
        }
        if (c != 0 && b->n < RT_BIG_LIMBS) {
            b->w[b->n++] = (unsigned int)c;
        }
    }
}

/* Base-10^9 long division; returns the digit count written to out[]. */
static int rt_big_dec(const rt_big *b, char *out) {
    rt_big t = *b;
    int len = 0;
    int i;
    if (t.n == 0) {
        out[0] = '0';
        return 1;
    }
    while (t.n > 0) {
        unsigned long long r = 0;
        for (i = t.n - 1; i >= 0; --i) {
            unsigned long long cur = (r << 32) | (unsigned long long)t.w[i];
            t.w[i] = (unsigned int)(cur / 1000000000u);
            r = cur % 1000000000u;
        }
        for (i = 0; i < 9; ++i) {
            out[len++] = (char)('0' + (int)(r % 10));
            r /= 10;
        }
        while (t.n > 0 && t.w[t.n - 1] == 0) {
            --t.n;
        }
    }
    /* digits came out least-significant-first; flip and drop leading zeros */
    for (i = 0; i < len / 2; ++i) {
        char c = out[i];
        out[i] = out[len - 1 - i];
        out[len - 1 - i] = c;
    }
    i = 0;
    while (i < len - 1 && out[i] == '0') {
        ++i;
    }
    if (i != 0) {
        int k;
        for (k = 0; k < len - i; ++k) {
            out[k] = out[k + i];
        }
        len -= i;
    }
    return len;
}

/* Exact decimal of `mant * 2^e` (mant > 0) as value = 0.<digits> * 10^exp,
 * with no trailing zeros in digits. */
static void rt_exact(unsigned long long mant, int e, char *digits, int *dlen, int *exp) {
    rt_big b;
    char raw[RT_DEC_CAP];
    int len, i;
    rt_big_set(&b, mant);
    if (e < 0) {
        for (i = 0; i < -e; ++i) {
            rt_big_mul5(&b);
        }
    } else if (e > 0) {
        rt_big_shl(&b, e);
    }
    len = rt_big_dec(&b, raw);
    i = len;
    while (i > 1 && raw[i - 1] == '0') {
        --i;
    }
    *exp = len + (e < 0 ? e : 0);
    *dlen = i;
    for (len = 0; len < i; ++len) {
        digits[len] = raw[len];
    }
}

/* Round exact digits to p significant digits (half-even), writing exactly
 * p digits. The decimal point position only moves when the rounding carries
 * all the way out (999...9 -> 10^p). */
static void rt_round_p(const char *vd, int vn, int ve, int p, char *out, int *exp) {
    int i;
    int up;
    if (vn <= p) {
        for (i = 0; i < vn; ++i) {
            out[i] = vd[i];
        }
        for (; i < p; ++i) {
            out[i] = '0';
        }
        *exp = ve;
        return;
    }
    if (vd[p] > '5') {
        up = 1;
    } else if (vd[p] < '5') {
        up = 0;
    } else {
        int any = 0;
        for (i = p + 1; i < vn; ++i) {
            if (vd[i] != '0') {
                any = 1;
                break;
            }
        }
        if (any) {
            up = 1;
        } else {
            up = ((vd[p - 1] - '0') & 1) != 0;
        }
    }
    for (i = 0; i < p; ++i) {
        out[i] = vd[i];
    }
    *exp = ve;
    if (!up) {
        return;
    }
    for (i = p - 1; i >= 0; --i) {
        if (out[i] == '9') {
            out[i] = '0';
        } else {
            out[i] = (char)(out[i] + 1);
            return;
        }
    }
    out[0] = '1';
    for (i = 1; i < p; ++i) {
        out[i] = '0';
    }
    *exp = ve + 1;
}

/* Compare two values written as 0.<digits> * 10^exp. */
static int rt_dec_cmp(const char *a, int alen, int aexp, const char *b, int blen, int bexp) {
    int n, i;
    if (aexp != bexp) {
        return aexp < bexp ? -1 : 1;
    }
    n = alen > blen ? alen : blen;
    for (i = 0; i < n; ++i) {
        char ca = i < alen ? a[i] : '0';
        char cb = i < blen ? b[i] : '0';
        if (ca != cb) {
            return ca < cb ? -1 : 1;
        }
    }
    return 0;
}

/* Shortest round-tripping decimal for a finite, non-integral fast-path
 * double. Writes into out and returns the length. */
/* format_float() from crates/wang-core/src/value.rs, in three cases. */
static int rt_fmt_decimal(double value, char *out, int cap);

static int rt_fmt_float(double value, char *buf, int cap) {
    union {
        double f;
        unsigned long long u;
    } cv;
    unsigned long long raw;
    int neg, i, len;

    cv.f = value;
    raw = cv.u;
    neg = (int)(raw >> 63);
    if ((raw & 0x7FF0000000000000ULL) == 0x7FF0000000000000ULL) {
        const char *text;
        if ((raw & 0xFFFFFFFFFFFFFULL) != 0) {
            text = "NaN";
        } else {
            text = neg ? "-Inf" : "Inf";
        }
        len = 0;
        while (text[len] != '\0' && len + 1 < cap) {
            buf[len] = text[len];
            ++len;
        }
        buf[len] = '\0';
        return len;
    }
    /* Integral magnitudes below 1e16 always keep one fractional digit. */
    if (value > -1e16 && value < 1e16) {
        char itmp[24];
        int n = 0;
        unsigned long long mag;
        cv.u = raw & 0x7FFFFFFFFFFFFFFFULL;
        if (cv.f == (double)(long long)cv.f) {
            mag = (unsigned long long)cv.f;
            if (mag == 0) {
                itmp[n++] = '0';
            }
            while (mag > 0) {
                itmp[n++] = (char)('0' + (int)(mag % 10));
                mag /= 10;
            }
            len = 0;
            if (neg && len + 1 < cap) {
                buf[len++] = '-';
            }
            for (i = n - 1; i >= 0 && len + 1 < cap; --i) {
                buf[len++] = itmp[i];
            }
            if (len + 2 < cap) {
                buf[len++] = '.';
                buf[len++] = '0';
            }
            buf[len] = '\0';
            return len;
        }
    }
    return rt_fmt_decimal(value, buf, cap);
}

static int rt_fmt_decimal(double value, char *out, int cap) {
    union {
        double f;
        unsigned long long u;
    } cv;
    char vd[RT_DEC_CAP];
    char lod[RT_DEC_CAP];
    char hid[RT_DEC_CAP];
    char trial[24];
    char best[24];
    int vn, ve, lon, loe, hin, hie;
    int p, k, i;
    int neg;
    unsigned long long m, lo_mant, hi_mant;
    int e, lo_e, hi_e, m_even, bestdexp;
    unsigned long long raw;

    cv.f = value;
    raw = cv.u;
    neg = (int)(raw >> 63);
    p = (int)((raw >> 52) & 0x7FF);
    m = raw & 0xFFFFFFFFFFFFFULL;
    if (p == 0) {
        e = -1074; /* subnormal */
    } else {
        m |= (unsigned long long)1 << 52;
        e = p - 1075;
    }

    rt_exact(m, e, vd, &vn, &ve);

    /* Rounding interval around |v|: a candidate round-trips exactly when it
     * lands in (v - h_lo, v + h_hi). Landing on a bound is an IEEE tie, which
     * keeps the even mantissa. */
    if (m == ((unsigned long long)1 << 52) && e >= -1073) {
        lo_mant = 4 * m - 1;
        lo_e = e - 2;
    } else {
        lo_mant = 2 * m - 1;
        lo_e = e - 1;
    }
    hi_mant = 2 * m + 1;
    hi_e = e - 1;
    m_even = (m & 1) == 0;
    rt_exact(lo_mant, lo_e, lod, &lon, &loe);
    rt_exact(hi_mant, hi_e, hid, &hin, &hie);

    for (p = 1; p <= 17; ++p) {
        int cexp = 0;
        int found = 0;
        rt_round_p(vd, vn, ve, p, trial, &cexp);
        /* M0 is the p-digit value nearest |v|; when it misses the interval,
         * walk outward - at most three grid points fit, so five steps cover
         * every case. */
        for (k = 0; k < 5 && !found; ++k) {
            int off = k == 0 ? 0 : ((k & 1) ? (k + 1) / 2 : -(k / 2));
            int dexp = cexp;
            int usable = 1;
            int c;
            for (i = 0; i < p; ++i) {
                best[i] = trial[i];
            }
            if (off > 0) {
                for (i = p - 1; i >= 0; --i) {
                    if (best[i] == '9') {
                        best[i] = '0';
                    } else {
                        best[i] = (char)(best[i] + 1);
                        break;
                    }
                }
                if (i < 0) {
                    best[0] = '1';
                    for (i = 1; i < p; ++i) {
                        best[i] = '0';
                    }
                    dexp = cexp + 1;
                }
            } else if (off < 0) {
                for (i = p - 1; i >= 0; --i) {
                    if (best[i] == '0') {
                        best[i] = '9';
                    } else {
                        best[i] = (char)(best[i] - 1);
                        break;
                    }
                }
                if (i < 0) {
                    usable = 0;
                }
            }
            if (!usable) {
                continue;
            }
            c = rt_dec_cmp(best, p, dexp, lod, lon, loe);
            if (c < 0 || (c == 0 && !m_even)) {
                continue;
            }
            c = rt_dec_cmp(best, p, dexp, hid, hin, hie);
            if (c > 0 || (c == 0 && !m_even)) {
                continue;
            }
            bestdexp = dexp;
            found = 1;
        }
        if (found) {
            int len = 0;
            int n = p;
            while (n > 1 && best[n - 1] == '0') {
                --n;
            }
            if (neg) {
                out[len++] = '-';
            }
            if (bestdexp <= 0) {
                if (len + 3 >= cap) {
                    break;
                }
                out[len++] = '0';
                out[len++] = '.';
                for (i = 0; i < -bestdexp && len + 1 < cap; ++i) {
                    out[len++] = '0';
                }
                for (i = 0; i < n && len + 1 < cap; ++i) {
                    out[len++] = best[i];
                }
            } else if (bestdexp >= n) {
                for (i = 0; i < n && len + 1 < cap; ++i) {
                    out[len++] = best[i];
                }
                for (i = 0; i < bestdexp - n && len + 1 < cap; ++i) {
                    out[len++] = '0';
                }
            } else {
                for (i = 0; i < bestdexp && len + 1 < cap; ++i) {
                    out[len++] = best[i];
                }
                if (len + 1 < cap) {
                    out[len++] = '.';
                }
                for (; i < n && len + 1 < cap; ++i) {
                    out[len++] = best[i];
                }
            }
            if (len < cap) {
                out[len] = '\0';
                return len;
            }
            break;
        }
    }
    /* Unreachable for finite doubles (17 digits always round-trips), but
     * never hand back an empty string. */
    out[0] = '0';
    out[1] = '\0';
    return 1;
}


#if defined(WANG_FREESTANDING)
/* ---- freestanding implementation (hello-scale subset) ------------------ */

static WangStr *fs_str_alloc_cap(fs_size_t len, fs_size_t cap) {
    WangStr *s = (WangStr *)fs_alloc_raw(sizeof(WangStr), 0);
    if (s == 0) {
        return 0;
    }
    s->data = (char *)fs_alloc_raw(cap + 1u, 1);
    if (s->data == 0) {
        return 0;
    }
    s->len = len;
    s->cap = cap;
    s->owner_len = 0;
    s->owner = 0;
    s->data[len] = '\0';
    return s;
}

static WangStr *fs_str_alloc(fs_size_t len) {
    return fs_str_alloc_cap(len, len);
}

WangStr *wang_str_new(const char *ptr, fs_size_t len) {
    WangStr *s = fs_str_alloc(len);
    if (s == 0) {
        return 0;
    }
    if (len != 0 && ptr != 0) {
        wang_memcpy(s->data, ptr, len);
    }
    return s;
}

static fs_size_t fs_capacity_for(fs_size_t need) {
    if (need < 8u) {
        return 8u;
    }
    fs_size_t p = 8u;
    while (p < need) {
        p *= 2u;
    }
    return p;
}

/* String concatenation.
 *
 * Lifecycle contract relied on here: the AOT lowering passes the previous
 * binding as `a`; once this call returns that local is overwritten and `a`
 * is never referenced again. No other value aliases it in the scalar/string
 * lowering (eq/cmp are const readers and retain nothing). When the left
 * buffer has spare capacity we append in place; otherwise we allocate a
 * fresh doubling-capacity string and release the previous left operand back
 * to the free-list. Bytes are copied out of `a` before either free, so a
 * self-alias (`a == b`) cannot read freed memory. */
WangStr *wang_str_concat(const WangStr *a, const WangStr *b) {
    fs_size_t alen = a == 0 ? 0 : a->len;
    fs_size_t blen = b == 0 ? 0 : b->len;
    fs_size_t need = alen + blen;
    if (a != 0) {
        WangStr *ma = (WangStr *)a;
        if (ma->cap >= need) {
            if (blen != 0) {
                wang_memcpy(ma->data + alen, b->data, blen);
            }
            ma->len = need;
            ma->data[need] = '\0';
            return ma;
        }
        WangStr *s = fs_str_alloc_cap(need, fs_capacity_for(need));
        if (s == 0) {
            return 0;
        }
        if (alen != 0) {
            wang_memcpy(s->data, a->data, alen);
        }
        if (blen != 0) {
            wang_memcpy(s->data + alen, b->data, blen);
        }
        fs_free(a->data);
        fs_free((void *)a);
        return s;
    }
    WangStr *s = fs_str_alloc_cap(need, fs_capacity_for(need));
    if (s == 0) {
        return 0;
    }
    if (blen != 0) {
        wang_memcpy(s->data, b->data, blen);
    }
    return s;
}

WangStr *wang_str_from_int(fs_i64 value) {
    char buf[32];
    fs_u64 v;
    fs_size_t i = sizeof(buf);
    fs_bool neg = value < 0;
    // Negate in unsigned space. `v = -v` is undefined for i64::MIN and MSVC
    // leaves v negative, so the digit loop never ran and -9223372036854775808
    // formatted as a bare "-". The cast to i64 of -inf produces exactly that
    // value, so the bug was reachable from ordinary Wang source.
    if (neg) {
        v = 0u - (fs_u64)value;
    } else {
        v = (fs_u64)value;
    }
    buf[--i] = '\0';
    if (v == 0) {
        buf[--i] = '0';
    }
    while (v > 0 && i > 0) {
        buf[--i] = (char)('0' + (unsigned)(v % 10));
        v /= 10;
    }
    if (neg && i > 0) {
        buf[--i] = '-';
    }
    return wang_str_new(buf + i, wang_strlen(buf + i));
}

WangStr *wang_str_from_float(double value) {
    char buf[512];
    int n = rt_fmt_float(value, buf, (int)sizeof(buf));
    return wang_str_new(buf, (fs_size_t)n);
}

WangStr *wang_str_from_bool(fs_i64 value) {
    return value != 0 ? wang_str_new("true", 4) : wang_str_new("false", 5);
}

fs_i64 wang_str_eq(const WangStr *a, const WangStr *b) {
    fs_size_t alen = a == 0 ? 0 : a->len;
    fs_size_t blen = b == 0 ? 0 : b->len;
    if (alen != blen) {
        return 0;
    }
    if (alen == 0) {
        return 1;
    }
    for (fs_size_t i = 0; i < alen; ++i) {
        if (a->data[i] != b->data[i]) {
            return 0;
        }
    }
    return 1;
}

fs_i64 wang_str_cmp(const WangStr *a, const WangStr *b) {
    fs_size_t alen = a == 0 ? 0 : a->len;
    fs_size_t blen = b == 0 ? 0 : b->len;
    fs_size_t common = alen < blen ? alen : blen;
    for (fs_size_t i = 0; i < common; ++i) {
        /* Match memcmp and the VM for UTF-8 bytes above 0x7f. */
        unsigned char lhs = (unsigned char)a->data[i];
        unsigned char rhs = (unsigned char)b->data[i];
        if (lhs < rhs) {
            return -1;
        }
        if (lhs > rhs) {
            return 1;
        }
    }
    if (alen == blen) {
        return 0;
    }
    return alen < blen ? -1 : 1;
}

void wang_print_str(const WangStr *s) {
    if (s != 0 && s->len != 0) {
        fs_write(s->data, s->len);
    }
}

void wang_println_str(const WangStr *s) {
    fs_heap_enter();
    wang_print_str(s);
    fs_write("\n", 1);
    fs_heap_leave();
}

void wang_print_int(fs_i64 value) {
    WangStr *s = wang_str_from_int(value);
    wang_print_str(s);
}

void wang_println_int(fs_i64 value) {
    WangStr *s = wang_str_from_int(value);
    wang_println_str(s);
}

void wang_print_float(double value) {
    char buf[512];
    int n = rt_fmt_float(value, buf, (int)sizeof(buf));
    if (n > 0) {
        fs_write(buf, (fs_size_t)n);
    }
}

void wang_println_float(double value) {
    char buf[512];
    int n = rt_fmt_float(value, buf, (int)sizeof(buf));
    if (n > 0) {
        fs_write(buf, (fs_size_t)n);
    }
    fs_write("\n", 1);
}

void wang_print_bool(fs_i64 value) {
    fs_write(value != 0 ? "true" : "false", value != 0 ? 4 : 5);
}

void wang_println_bool(fs_i64 value) {
    fs_write(value != 0 ? "true\n" : "false\n", value != 0 ? 5 : 6);
}

/* Unused in the hello subset: defined as stubs so every declared symbol
 * resolves. Channels/tasks/tokens are not functional under freestanding v1. */
/* Bounded channels. The hosted runtime uses a condvar; freestanding keeps the
 * same semantics with a per-channel critical section plus 1 ms polling, which
 * needs no CRT and matches the interpreter for send/receive/close ordering. */
void wang_fail(const char *ptr, fs_size_t len);
static int fs_task_should_stop(void);
static int fs_task_can_select_pair(void);
extern void InitializeCriticalSection(fs_ptr cs);
extern void EnterCriticalSection(fs_ptr cs);
extern void LeaveCriticalSection(fs_ptr cs);

typedef struct FsChan {
    fs_i64 cap;
    fs_i64 len;
    fs_i64 head;
    volatile fs_i64 closed;
    volatile fs_i64 cancelled_ok;
    fs_i64 *data;
    fs_i64 cs[8]; /* opaque RTL_CRITICAL_SECTION (40 bytes, 8-aligned) */
} FsChan;

static FsChan *fs_chan(fs_i64 h) { return (FsChan *)(fs_size_t)h; }

/* Bounded ordinary pair observation. The generation gate is never held
 * while taking a channel or task (heap) gate. Mutation publishes its pulse
 * after unlocking the channel, and before a parked waiter can miss it. */
extern void AcquireSRWLockExclusive(fs_ptr lock);
extern void ReleaseSRWLockExclusive(fs_ptr lock);
extern fs_bool SleepConditionVariableSRW(fs_ptr cv, fs_ptr lock, fs_dword ms, fs_dword flags);
extern void WakeAllConditionVariable(fs_ptr cv);
static fs_ptr fs_channel_select_lock; /* SRWLOCK_INIT == zero */
static fs_ptr fs_channel_select_cv;   /* CONDITION_VARIABLE_INIT == zero */
static fs_u64 fs_channel_select_version;

static void fs_channel_notify_selectors(void) {
    AcquireSRWLockExclusive(&fs_channel_select_lock);
    ++fs_channel_select_version;
    WakeAllConditionVariable(&fs_channel_select_cv);
    ReleaseSRWLockExclusive(&fs_channel_select_lock);
}

static fs_u64 fs_channel_selection_version(void) {
    AcquireSRWLockExclusive(&fs_channel_select_lock);
    fs_u64 result = fs_channel_select_version;
    ReleaseSRWLockExclusive(&fs_channel_select_lock);
    return result;
}

static int fs_channel_wait_after(fs_u64 observed) {
    AcquireSRWLockExclusive(&fs_channel_select_lock);
    int ok = 1;
    while (fs_channel_select_version == observed) {
        if (!SleepConditionVariableSRW(&fs_channel_select_cv, &fs_channel_select_lock, 0xffffffffu, 0)) {
            ok = 0;
            break;
        }
    }
    ReleaseSRWLockExclusive(&fs_channel_select_lock);
    return ok;
}

fs_i64 wang_channel_select_pair(fs_i64 a, fs_i64 b) {
    FsChan *left = fs_chan(a), *right = fs_chan(b);
    if (left == 0 || right == 0) return -3; /* invalid input, not an index */
    if (!fs_task_can_select_pair()) return -1; /* explicit scope refusal */
    if (fs_task_should_stop()) return -2; /* generated cleanup, not an index */
    FsChan *first = (fs_size_t)left <= (fs_size_t)right ? left : right;
    FsChan *second = first == left ? right : left;
    for (;;) {
        fs_u64 observed = fs_channel_selection_version();
        if (fs_task_should_stop()) return -2;
        EnterCriticalSection(first->cs);
        if (second != first) EnterCriticalSection(second->cs);
        int l = left->len != 0 || left->closed;
        int r = right->len != 0 || right->closed;
        if (second != first) LeaveCriticalSection(second->cs);
        LeaveCriticalSection(first->cs);
        if (fs_task_should_stop()) return -2;
        if (l) return 0;
        if (r) return 1;
        if (!fs_channel_wait_after(observed)) return -3;
    }
}

fs_i64 wang_channel_create(fs_i64 c) {
    if (c < 1) {
        c = 1;
    }
    if (c > 1000000) {
        c = 1000000;
    }
    FsChan *ch = (FsChan *)wang_rt_alloc(sizeof(FsChan));
    if (ch == 0) {
        return 0;
    }
    ch->cap = c;
    ch->len = 0;
    ch->head = 0;
    ch->closed = 0;
    ch->cancelled_ok = 0;
    ch->data = (fs_i64 *)wang_rt_alloc((fs_size_t)c * sizeof(fs_i64));
    if (ch->data == 0) {
        wang_rt_free(ch);
        return 0;
    }
    InitializeCriticalSection((fs_ptr)ch->cs);
    return (fs_i64)(fs_size_t)ch;
}

fs_i64 wang_channel_try_send(fs_i64 h, fs_i64 v) {
    FsChan *ch = fs_chan(h);
    if (ch == 0) {
        return 0;
    }
    fs_i64 ok = 0;
    EnterCriticalSection((fs_ptr)ch->cs);
    if (!ch->closed && ch->len < ch->cap) {
        ch->data[(ch->head + ch->len) % ch->cap] = v;
        ch->len += 1;
        ok = 1;
    }
    LeaveCriticalSection((fs_ptr)ch->cs);
    if (ok) fs_channel_notify_selectors();
    return ok;
}

fs_i64 wang_channel_send(fs_i64 h, fs_i64 v) {
    FsChan *ch = fs_chan(h);
    if (ch == 0) {
        return 0;
    }
    for (;;) {
        if (wang_channel_try_send(h, v)) {
            return 1;
        }
        EnterCriticalSection((fs_ptr)ch->cs);
        fs_i64 closed = ch->closed;
        LeaveCriticalSection((fs_ptr)ch->cs);
        if (closed) {
            const char *msg = "send on closed channel";
            wang_fail(msg, 24);
            return 0;
        }
        if (fs_task_should_stop()) {
            return 0;
        }
        Sleep(1);
    }
}

static fs_i64 fs_channel_try_pop(fs_i64 h, fs_i64 *out) {
    FsChan *ch = fs_chan(h);
    if (ch == 0 || out == 0) {
        return 0;
    }
    EnterCriticalSection((fs_ptr)ch->cs);
    fs_i64 present = ch->len > 0;
    if (present) {
        *out = ch->data[ch->head];
        ch->head = (ch->head + 1) % ch->cap;
        ch->len -= 1;
    }
    LeaveCriticalSection((fs_ptr)ch->cs);
    return present;
}

fs_i64 wang_channel_try_receive(fs_i64 h) {
    fs_i64 value = 0;
    fs_channel_try_pop(h, &value);
    return value;
}

/* Private checked Win64 bridge: only a present word writes the caller's slot. */
fs_i64 wang_channel_try_receive_i64_v1(fs_i64 h, fs_i64 *out) {
    return fs_channel_try_pop(h, out);
}

fs_i64 wang_channel_receive(fs_i64 h) {
    FsChan *ch = fs_chan(h);
    if (ch == 0) {
        return 0;
    }
    for (;;) {
        EnterCriticalSection((fs_ptr)ch->cs);
        if (ch->len > 0) {
            fs_i64 value = ch->data[ch->head];
            ch->head = (ch->head + 1) % ch->cap;
            ch->len -= 1;
            LeaveCriticalSection((fs_ptr)ch->cs);
            return value;
        }
        fs_i64 closed = ch->closed;
        LeaveCriticalSection((fs_ptr)ch->cs);
        if (closed) {
            return 0;
        }
        if (fs_task_should_stop()) {
            return 0;
        }
        Sleep(1);
    }
}

fs_i64 wang_channel_receive_or(fs_i64 h, fs_i64 fb) {
    FsChan *ch = fs_chan(h);
    if (ch == 0) {
        return fb;
    }
    fs_i64 got = 0;
    EnterCriticalSection((fs_ptr)ch->cs);
    fs_i64 has = ch->len > 0;
    if (has) {
        got = ch->data[ch->head];
        ch->head = (ch->head + 1) % ch->cap;
        ch->len -= 1;
    }
    LeaveCriticalSection((fs_ptr)ch->cs);
    return has ? got : fb;
}

fs_i64 wang_channel_close(fs_i64 h) {
    FsChan *ch = fs_chan(h);
    if (ch == 0) {
        return 0;
    }
    EnterCriticalSection((fs_ptr)ch->cs);
    ch->closed = 1;
    LeaveCriticalSection((fs_ptr)ch->cs);
    fs_channel_notify_selectors();
    return 1;
}

fs_i64 wang_channel_closed(fs_i64 h) {
    FsChan *ch = fs_chan(h);
    if (ch == 0) {
        return 0;
    }
    EnterCriticalSection((fs_ptr)ch->cs);
    fs_i64 closed = ch->closed;
    LeaveCriticalSection((fs_ptr)ch->cs);
    return closed;
}

fs_i64 wang_channel_len(fs_i64 h) {
    FsChan *ch = fs_chan(h);
    if (ch == 0) {
        return 0;
    }
    EnterCriticalSection((fs_ptr)ch->cs);
    fs_i64 len = ch->len;
    LeaveCriticalSection((fs_ptr)ch->cs);
    return len;
}

fs_i64 wang_channel_capacity(fs_i64 h) {
    FsChan *ch = fs_chan(h);
    return ch == 0 ? 0 : ch->cap;
}
/* Threaded tasks. These used to be no-op stubs so `wang func f(...)` silently
 * dropped the worker body: the freestanding object is what the in-tree linker
 * consumes, so the hosted implementation below never ran in native builds.
 * CreateThread needs no CRT, and the per-task record lives on the shared
 * free-list arena (`wang_rt_alloc`), so nothing here pulls in libc. */
extern fs_handle CreateThread(fs_ptr sa, fs_size_t stack, fs_ptr start, fs_ptr param, fs_dword flags, fs_dword *tid);

extern fs_bool CloseHandle(fs_handle h);

typedef void (*fs_task_entry)(fs_ptr);
typedef fs_i64 (*fs_resume_entry)(fs_ptr, fs_i64, fs_i64);

typedef struct FsTaskRec FsTaskRec;
typedef struct FsResume FsResume;
typedef struct FsResumeWorker FsResumeWorker;
/* Private to this scheduler. A dormant ticket carries no previous outcome.
 * START and a refused dependency are not target terminal states. */
typedef enum {
    FS_RESUME_WAITING,
    FS_RESUME_START,
    FS_RESUME_COMPLETED,
    FS_RESUME_CANCELLED,
    FS_RESUME_FAILED,
    FS_RESUME_CYCLE
} FsResumeDelivery;

struct FsResume {
    FsTaskRec *task;
    FsResumeWorker *worker; /* frame custody while a stage executes under this lease */
    FsResume *next;
    FsResume **target_link;
    FsResume *next_dormant;
    FsResume **dormant_link;
    fs_resume_entry entry;
    fs_i64 slots[WANG_RESUME_FRAME_SLOTS]; /* captures, spills, initialized mask, next PC */
    fs_u64 targets;
    fs_u32 sites;
    fs_u64 edges;
    unsigned remaining;
    fs_i64 pc;
    FsResumeDelivery delivery;
    int admitted;
};

struct FsTaskRec {
    fs_i64 worker_id;
    fs_handle thread;
    fs_task_entry entry;
    fs_ptr ctx;
    fs_i32 done; /* protected by the heap lock */
    fs_i32 requested; /* protected by the heap lock */
    fs_i32 terminal_cancelled; /* protected by the heap lock */
    fs_i64 tok; /* cancellation token pointer, 0 when the task has none */
    fs_i32 detached;
    struct FsTaskRec *parent;
    fs_size_t children;
    fs_i32 body_finished;
    fs_i32 child_cancelled;
    fs_i32 fallible;
    fs_i32 body_failed;
    fs_i32 child_failed;
    fs_i32 terminal_failed;
    fs_i32 deadline_reason;
    FsResume *waiters;

    FsTaskRec *registry_next;
};

/* Blocking primitives return to generated cancellation checks. Never exit
 * the OS thread here: stack locals and thunk captures still need releasing. */
extern fs_dword TlsAlloc(void);
extern fs_bool TlsSetValue(fs_dword slot, fs_ptr value);
extern fs_ptr TlsGetValue(fs_dword slot);
static fs_dword fs_task_tls = 0xFFFFFFFFu;
static fs_i64 fs_pending_workers = 0; /* includes dormant resume tickets */
static fs_i64 fs_next_worker_id = 2;
static fs_i64 fs_live_resume = 0;
static FsResume *fs_dormant_resumes = 0;
static FsTaskRec *fs_task_registry = 0; /* handled tasks already live for the process */
#define WANG_MAX_RESUMABLE_TASKS 256

extern fs_handle CreateEventA(fs_ptr attributes, fs_bool manual, fs_bool signalled, const char *name);
extern fs_bool SetEvent(fs_handle handle);
extern fs_dword WaitForSingleObject(fs_handle handle, fs_dword ms);
extern fs_u64 GetTickCount64(void);
/* Non-null only while this exact reactor generation accepts queue pulses. */
static fs_handle fs_deadline_signal;
#define FS_DEADLINE_REAP_WAIT_MS 3000u
typedef enum {
    FS_DEADLINE_REAP_CLEAR,
    FS_DEADLINE_REAP_BUSY,
    FS_DEADLINE_REAP_HELD
} FsDeadlineReap;
static FsDeadlineReap fs_deadline_reap_idle(void);
static int fs_deadline_physically_empty_locked(void);

#if defined(WANG_PRIVATE_LOCAL_IO_PROBE)
static fs_handle fs_local_io_port;
static fs_handle fs_local_io_thread;
static int fs_local_integrity_failure;
static void fs_local_io_cancel_pulse(void);
static void fs_local_close_handle(fs_handle);
static void fs_local_io_join_stopped(void) {
    if (fs_local_io_port == 0 && fs_local_io_thread != 0) {
        if (WaitForSingleObject(fs_local_io_thread, 0xffffffffu) == 0) {
            fs_local_close_handle(fs_local_io_thread);
            fs_local_io_thread = 0;
        } else {
            fs_local_integrity_failure = 1;
        }
    }
}
#endif

#include "ordinary_worker_retire_fs.inc"
#include "resume_worker_retire_fs.inc"

void wang_task_drain(void) {
    int waiting_for_ordinary = 0;
    fs_u64 ordinary_started = 0;
    int waiting_for_resume_tail = 0;
    fs_u64 resume_tail_started = 0;
    int waiting_for_retirement = 0;
    fs_u64 retirement_started = 0;
    for (;;) {
        fs_heap_enter();
        int working = fs_pending_workers != 0 || fs_deadline_signal != 0;
#if defined(WANG_PRIVATE_LOCAL_IO_PROBE)
        if (!working && fs_local_io_port == 0) fs_local_io_join_stopped();
        else if (fs_local_io_port != 0) working = 1;
#endif
        fs_heap_leave();
        FsResumeReap resumed = fs_resume_reap_one(working ? 0 : FS_RESUME_REAP_WAIT_MS);
        if (resumed == FS_RESUME_REAP_HELD) {
            fs_resume_fail_integrity();
            return;
        }
        if (working || resumed == FS_RESUME_REAP_EMPTY || resumed == FS_RESUME_REAP_PROGRESS) {
            waiting_for_resume_tail = 0;
        } else {
            /* No logical work, but the final physical tail or its sole claim
             * is still owed. A lack of evidence never authorizes root exit. */
            if (!waiting_for_resume_tail) {
                resume_tail_started = GetTickCount64();
                waiting_for_resume_tail = 1;
            }
            if (GetTickCount64() - resume_tail_started >= 2u * FS_RESUME_REAP_WAIT_MS) {
                fs_resume_fail_integrity();
                return;
            }
        }
        if (!working && resumed != FS_RESUME_REAP_EMPTY) {
            if (resumed != FS_RESUME_REAP_PROGRESS) Sleep(1);
            continue;
        }
        FsOrdinaryReap workers = fs_ordinary_reap_one(working ? 0 : FS_ORDINARY_WAIT_MS);
        if (workers == FS_ORDINARY_REAP_HELD) {
            fs_ordinary_fail_drain();
            return;
        }
        if (working) {
            waiting_for_ordinary = 0;
            waiting_for_retirement = 0;
            if (workers == FS_ORDINARY_REAP_PROGRESS) continue;
        } else if (workers == FS_ORDINARY_REAP_BUSY) {
            if (!waiting_for_ordinary) {
                ordinary_started = GetTickCount64();
                waiting_for_ordinary = 1;
            }
            if (GetTickCount64() - ordinary_started >= 2u * FS_ORDINARY_WAIT_MS) {
                fs_ordinary_fail_drain();
                return;
            }
        } else if (workers == FS_ORDINARY_REAP_PROGRESS) {
            continue;
        } else {
            waiting_for_ordinary = 0;
            if (!waiting_for_retirement) {
                retirement_started = GetTickCount64();
                waiting_for_retirement = 1;
            }
            FsDeadlineReap result = fs_deadline_reap_idle();
            if (result == FS_DEADLINE_REAP_CLEAR) {
                /* Recheck after leaving G for OS work: a new active timer or
                 * another worker must not be skipped across that window. */
                fs_heap_enter();
                int empty = fs_pending_workers == 0 && fs_ordinary_physically_empty_locked() &&
                    fs_resume_physically_empty_locked() && fs_deadline_physically_empty_locked();
#if defined(WANG_PRIVATE_LOCAL_IO_PROBE)
                empty = empty && !fs_local_io_port; /* preserve the independent probe drain contract */
#endif
                fs_heap_leave();
                if (empty) return;
                waiting_for_retirement = 0;
                continue;
            }
            if (result == FS_DEADLINE_REAP_HELD ||
                GetTickCount64() - retirement_started >= 2u * FS_DEADLINE_REAP_WAIT_MS) {
                /* The existing standalone drain ABI is void. Do not return
                 * a successful root result on unknown physical retirement.
                 * This is process failure, not a successful handle receipt. */
                const char *message = "wang: deadline service retirement unproved\n";
                fs_write_to(FS_STD_ERROR, message, wang_strlen(message));
                ExitProcess(1);
                return;
            }
        }
        Sleep(1);
    }
}

static FsTaskRec *fs_cur_task(void) {
    if (fs_task_tls == 0xFFFFFFFFu) {
        return 0;
    }
    return (FsTaskRec *)TlsGetValue(fs_task_tls);
}

fs_i64 wang_thread_id(void) {
    FsTaskRec *t = fs_cur_task();
    return t ? t->worker_id : 1;
}

fs_i64 wang_available_parallelism(void) {
    char buf[32];
    fs_dword n = GetEnvironmentVariableA("NUMBER_OF_PROCESSORS", buf, (fs_dword)sizeof(buf));
    if (n == 0 || n >= sizeof(buf)) return 1;
    fs_i64 value = 0;
    for (fs_dword i = 0; i < n; ++i) {
        if (buf[i] < '0' || buf[i] > '9') return 1;
        value = value * 10 + (buf[i] - '0');
    }
    return value > 0 ? value : 1;
}

/* The heap lock protects ancestor links through terminal publication. */
static int fs_task_cancel_requested(FsTaskRec *t) {
    for (; t != 0; t = t->parent) {
        if (t->requested || (t->tok != 0 && *(fs_i64 *)(fs_size_t)t->tok != 0)) return 1;
    }
    return 0;
}

/* Target terminal publication and the dormancy claim share this heap lock. */
static void fs_resume_unindex(FsResume *frame) {
    *frame->dormant_link = frame->next_dormant;
    if (frame->next_dormant != 0) frame->next_dormant->dormant_link = frame->dormant_link;
    frame->dormant_link = 0;
    frame->target_link = 0;
}

static FsResume *fs_resume_collect_cancelled(void) {
    if (fs_deadline_signal != 0) SetEvent(fs_deadline_signal);
    fs_channel_notify_selectors();
#if defined(WANG_PRIVATE_LOCAL_IO_PROBE)
    fs_local_io_cancel_pulse();
#endif
    FsResume *discard = 0;
    for (FsResume *frame = fs_dormant_resumes; frame != 0;) {
        FsResume *next = frame->next_dormant;
        if (fs_task_cancel_requested(frame->task)) {
            *frame->target_link = frame->next;
            if (frame->next != 0) frame->next->target_link = frame->target_link;
            fs_resume_unindex(frame);
            frame->next = discard;
            discard = frame;
        }
        frame = next;
    }
    return discard;
}

/* Called under the heap gate, after final child drain and failure precedence.
 * Both registration orders must copy the same frozen outcome into the ticket. */
static FsResumeDelivery fs_resume_terminal(const FsTaskRec *target) {
    if (target->terminal_failed) return FS_RESUME_FAILED;
    if (target->terminal_cancelled) return FS_RESUME_CANCELLED;
    return FS_RESUME_COMPLETED;
}

static void fs_task_finish(FsTaskRec *t, FsResume **ready) {
    t->body_finished = 1;
    while (t->body_finished && t->children == 0) {
        t->terminal_failed = t->body_failed || t->child_failed;
        t->terminal_cancelled = !t->terminal_failed && (t->child_cancelled || fs_task_cancel_requested(t));
        FsResume *waiter = t->waiters;
        t->waiters = 0;
        while (waiter != 0) {
            FsResume *next = waiter->next;
            fs_resume_unindex(waiter);
            waiter->delivery = fs_resume_terminal(t);
            waiter->next = *ready;
            *ready = waiter;
            waiter = next;
        }
        t->done = 1;
        FsTaskRec *parent = t->parent;
        if (parent == 0) return;
        parent->children--;
        parent->child_cancelled |= t->terminal_cancelled;
        parent->child_failed |= t->terminal_failed;
        t->parent = 0;
        t = parent;
    }
}

static int fs_task_can_select_pair(void) {
    FsTaskRec *task = fs_cur_task();
    return task == 0 || task->fallible;
}

/* The trampoline marks completion only after generated cleanup. */
static int fs_task_should_stop(void) {
    FsTaskRec *t = fs_cur_task();
    if (t == 0) {
        return 0;
    }
    fs_heap_enter();
    int stop = fs_task_cancel_requested(t);
    fs_heap_leave();
    return stop;
}

static fs_dword fs_task_tramp(fs_ptr raw);
static fs_dword fs_task_tramp_owned_ctx(fs_ptr raw);

fs_ptr wang_task_ctx_new(fs_i64 n, fs_i64 a0, fs_i64 a1, fs_i64 a2, fs_i64 a3) {
    fs_i64 *ctx = (fs_i64 *)wang_rt_alloc(5 * sizeof(fs_i64));
    if (ctx == 0) {
        return 0;
    }
    ctx[0] = n;
    ctx[1] = a0;
    ctx[2] = a1;
    ctx[3] = a2;
    ctx[4] = a3;
    return (fs_ptr)ctx;
}

enum { FS_TASK_LINKED = 1, FS_TASK_FALLIBLE = 2, FS_TASK_OWNS_CONTEXT = 4 };

static fs_i64 fs_task_start(fs_i64 entry, fs_ptr ctx, fs_i32 detached, fs_i64 tok, int mode) {
    /* Healthy long-running roots also retire old leases at admissions.
     * Never block another worker or apply backpressure on a polling timeout.
     * A held receipt is permanent: transfer neither a context nor a thread. */
    for (int i = 0; i < FS_ORDINARY_REAP_BUDGET; ++i) {
        FsOrdinaryReap reaped = fs_ordinary_reap_one(0);
        if (reaped == FS_ORDINARY_REAP_HELD) return 0;
        if (reaped != FS_ORDINARY_REAP_PROGRESS) break;
    }
    FsOrdinaryThreadTask *worker =
        (FsOrdinaryThreadTask *)wang_rt_alloc(sizeof(FsOrdinaryThreadTask));
    if (!worker) {
        return 0;
    }
    FsTaskRec *t = &worker->task;
    /* Allocate the TLS slot before any worker starts, not competitively
     * inside the trampolines. Freestanding workers have one task each. */
    fs_heap_enter();
    if (fs_task_tls == 0xFFFFFFFFu) fs_task_tls = TlsAlloc();
    t->worker_id = fs_next_worker_id++;
    fs_heap_leave();
    if (fs_task_tls == 0xFFFFFFFFu) {
        wang_rt_free(worker);
        return 0;
    }
    t->entry = (fs_task_entry)(fs_size_t)entry;
    t->ctx = ctx;
    t->done = 0;
    t->requested = 0;
    t->terminal_cancelled = 0;
    t->tok = tok;
    t->detached = detached;
    FsTaskRec *parent = (mode & FS_TASK_LINKED) ? fs_cur_task() : 0;
    t->parent = parent != 0 && !parent->detached ? parent : 0;
    t->children = 0;
    t->body_finished = 0;
    t->child_cancelled = 0;
    t->fallible = (mode & FS_TASK_FALLIBLE) != 0;
    t->body_failed = 0;
    t->child_failed = 0;
    t->terminal_failed = 0;
    t->deadline_reason = 0;
    t->waiters = 0;

    t->registry_next = 0;
    t->thread = 0;
    worker->lease = (FsOrdinaryWorkerLease){0};
    /* Allocate the record before the OS call and publish every successful
     * returned handle under G. The entrant also acquires G before its body. */
    fs_heap_enter();
    /* Recheck under the same lock as CreateThread and lease publication.
     * A worker may have quarantined the scheduler after our zero-time probe. */
    if (fs_ordinary_fault || fs_ordinary_last_birth == ~(fs_u64)0 ||
        fs_ordinary_debt == ~(fs_size_t)0) {
        fs_heap_leave();
        wang_rt_free(worker);
        return 0;
    }
    worker->lease.birth = ++fs_ordinary_last_birth;
    fs_dword tid = 0;
    fs_ptr start = (mode & FS_TASK_OWNS_CONTEXT)
        ? (fs_ptr)fs_task_tramp_owned_ctx : (fs_ptr)fs_task_tramp;
    fs_handle thread = CreateThread(0, 0, start, (fs_ptr)worker, 0, &tid);
    if (!thread) {
        fs_heap_leave();
        wang_rt_free(worker);
        return 0; /* no OS handle transferred; unchanged caller ownership */
    }
    worker->lease.thread = thread;
    worker->lease.tid = tid;
    worker->lease.phase = FS_ORDINARY_LEASE_RUNNING;
    ++fs_ordinary_debt;
    if (!tid) fs_ordinary_fault = 1; /* ambiguous success stays owed */
    ++fs_pending_workers;
    if (!detached) {
        t->registry_next = fs_task_registry;
        fs_task_registry = t;
    }
    if (t->parent != 0) t->parent->children++;
    fs_heap_leave();
    return detached ? 1 : (fs_i64)(fs_size_t)t;
}

fs_i64 wang_task_spawn(fs_i64 e, fs_i64 ctx, fs_i64 tok) {
    return fs_task_start(e, (fs_ptr)(fs_size_t)ctx, 0, tok, 0);
}

/* Private counterpart of wang_task_ctx_new. Zero leaves the heap block
 * (and its staged arguments) with the caller; nonzero hands it to this
 * worker. The raw ordinary import keeps its original context contract. */
fs_i64 wang_task_spawn_owned_ctx(fs_i64 e, fs_i64 ctx) {
    if (!ctx) return 0;
    return fs_task_start(e, (fs_ptr)(fs_size_t)ctx, 0, 0, FS_TASK_OWNS_CONTEXT);
}

fs_i64 wang_task_spawn_scoped(fs_i64 e, fs_i64 ctx, fs_i64 tok) {
    return fs_task_start(e, (fs_ptr)(fs_size_t)ctx, 0, tok, FS_TASK_LINKED);
}

fs_i64 wang_task_spawn_fallible(fs_i64 e, fs_i64 ctx, fs_i64 tok) {
    return fs_task_start(e, (fs_ptr)(fs_size_t)ctx, 0, tok, FS_TASK_LINKED | FS_TASK_FALLIBLE);
}

/* Used only by the compiler-verified ordinary zero-capture leaf. */
fs_i64 wang_task_spawn_checked_leaf(fs_i64 e, fs_i64 ctx) {
    return fs_task_start(e, (fs_ptr)(fs_size_t)ctx, 0, 0, FS_TASK_FALLIBLE);
}

fs_i64 wang_task_spawn_detached(fs_i64 e, fs_i64 ctx) {
    return fs_task_start(e, (fs_ptr)(fs_size_t)ctx, 1, 0, 0);
}

static void fs_dispatch_resumes(FsResume *ready);

/* No user or generated release callback executes under the heap lock. A 2
 * delivery enters only the generated capture release block, never the body. */
#if defined(WANG_PRIVATE_TYPED_DEADLINE_CUSTODY_PROBE)
static int fs_typed_probe_release(FsResume *frame, int failed);
static int fs_typed_probe_invoke(FsResume *frame, FsResumeDelivery delivery, fs_i64 *action);
static int fs_typed_probe_attach_locked(FsTaskRec *parent, FsTaskRec *child);
static int fs_typed_probe_holds_timer_locked(void);
#endif

static void fs_resume_discard(FsResume *frame, int failed, FsResume **ready) {
    FsTaskRec *task = frame->task;
    int admitted = frame->admitted;
#if defined(WANG_PRIVATE_TYPED_DEADLINE_CUSTODY_PROBE)
    if (!fs_typed_probe_release(frame, failed))
#endif
        frame->entry(frame->slots, frame->pc, 2);
    wang_rt_free(frame);
    fs_heap_enter();
    task->body_failed |= failed;
    if (admitted) --fs_live_resume;
    fs_task_finish(task, ready);
    if (admitted) --fs_pending_workers;
    fs_heap_leave();
}

static void fs_resume_discard_batch(FsResume *discard) {
    FsResume *ready = 0;
    while (discard != 0) {
        FsResume *next = discard->next;
        fs_resume_discard(discard, 0, &ready);
        discard = next;
    }
    fs_dispatch_resumes(ready);
}

/* Caller owns the heap gate, and there is no predecessor callback that can
 * still use the intrusive link. A closed target bypasses the wait list. */
static FsTaskRec *fs_resume_target(FsResume *frame) {
    if (frame->targets == WANG_RESUME_PRODUCED_DEADLINE) {
        return (FsTaskRec *)(fs_size_t)frame->slots[WANG_RESUME_DEADLINE_SLOT];
    }
    return (FsTaskRec *)(fs_size_t)frame->slots[wang_resume_selected_slot(frame->targets, (unsigned)frame->pc, frame->remaining)];
}

static void fs_resume_arm(FsResume *frame, FsResume **ready) {
    FsTaskRec *target = fs_resume_target(frame);
    int cycle = 0;
    for (FsTaskRec *scope = frame->task; scope != 0; scope = scope->parent) {
        if (scope == target) { cycle = 1; break; }
    }
    /* Re-arming clears the last PC's result. A cancelled waiter with a
     * pending target has no delivery: dispatch will only release its frame. */
    frame->delivery = cycle ? FS_RESUME_CYCLE
        : target->done ? fs_resume_terminal(target) : FS_RESUME_WAITING;
    if (frame->delivery != FS_RESUME_WAITING || fs_task_cancel_requested(frame->task)) {
        frame->next = *ready;
        *ready = frame;
    } else {
        frame->next = target->waiters;
        frame->target_link = &target->waiters;
        if (frame->next != 0) frame->next->target_link = &frame->next;
        target->waiters = frame;
        frame->next_dormant = fs_dormant_resumes;
        frame->dormant_link = &fs_dormant_resumes;
        if (frame->next_dormant != 0) frame->next_dormant->dormant_link = &frame->next_dormant;
        fs_dormant_resumes = frame;
    }
}

static fs_i64 fs_deadline_schedule(fs_i64 delay);

/* Only this checked Join callback consumes a Bool. The release-only
 * callback (2) remains separate; it is never a target outcome. */
static fs_i64 fs_resume_invoke(FsResume *frame) {
    FsResumeDelivery delivery = frame->delivery;
    frame->delivery = FS_RESUME_WAITING; /* the worker owns this one-shot ticket */
#if defined(WANG_PRIVATE_TYPED_DEADLINE_CUSTODY_PROBE)
    fs_i64 private_action;
    if (fs_typed_probe_invoke(frame, delivery, &private_action)) return private_action;
#endif
    switch (delivery) {
    case FS_RESUME_START:
        if (frame->pc != 0 || frame->targets != WANG_RESUME_PRODUCED_DEADLINE) return -1;
        return frame->entry(frame->slots, 0, 0);
    case FS_RESUME_COMPLETED:
    case FS_RESUME_CANCELLED:
    case FS_RESUME_FAILED:
    case FS_RESUME_CYCLE:
        if (frame->pc < 1 || frame->pc > frame->sites) return -1;
        return frame->entry(frame->slots, frame->pc, delivery == FS_RESUME_COMPLETED);
    default:
        return -1; /* dormant, duplicate or unknown delivery: never call the body */
    }
}

static fs_dword fs_resume_tramp(fs_ptr raw) {
    FsResumeWorker *worker = (FsResumeWorker *)raw;
    /* CreateThread may enter before it returns to the publisher. Share G
     * with the publisher before reading the returned original handle/TID. */
    fs_dword tid = GetCurrentThreadId();
    fs_heap_enter();
    FsResume *frame = worker->frame;
    fs_u64 birth = worker->birth;
    int owns_frame = fs_resume_owns_frame_locked(worker, frame, tid);
    if (!owns_frame) fs_resume_hold_owner_locked(worker);
    fs_heap_leave();
    if (!owns_frame) return 0;

    FsTaskRec *task = frame->task;
    int tls = TlsSetValue(fs_task_tls, (fs_ptr)task);
    if (tls && TlsGetValue(fs_task_tls) != (fs_ptr)task) {
        fs_heap_enter();
        fs_resume_hold_owner_locked(worker);
        fs_heap_leave();
        return 0;
    }
    int start = frame->pc == 0 && frame->targets == WANG_RESUME_PRODUCED_DEADLINE;
    fs_i64 action = tls ? fs_resume_invoke(frame) : 0;
    /* The prologue does not yield an arbitrary Task handle. An action in
     * [1, 2^32] transports exactly one signed int32 duration to the existing
     * deadline service while this worker has the continuation's scope TLS. */
    int duration_ok = action > 0 && (fs_u64)action <= 0x100000000ull;
    fs_i64 produced = 0;
    if (start && duration_ok && !fs_task_should_stop()) {
        fs_i64 bits = action - 1;
        fs_i64 delay = bits > 0x7fffffffll ? bits - 0x100000000ll : bits;
        produced = fs_deadline_schedule(delay);
    }
    /* A failed initial install on the authenticated fresh worker did not
     * invoke user code; keep its old Failed transition. An installed TLS
     * slot that cannot be authenticated and cleared cannot hand off a frame. */
    if (tls && (TlsGetValue(fs_task_tls) != (fs_ptr)task ||
                !TlsSetValue(fs_task_tls, (fs_ptr)0) ||
                TlsGetValue(fs_task_tls) != 0 || GetLastError() != 0)) {
        fs_heap_enter();
        fs_resume_hold_owner_locked(worker);
        fs_heap_leave();
        return 0;
    }
    FsResume *ready = 0;
    fs_heap_enter();
    if (worker->birth != birth || !fs_resume_owns_frame_locked(worker, frame, tid)) {
        fs_resume_hold_owner_locked(worker);
        fs_heap_leave();
        return 0;
    }
    int cancelled = fs_task_cancel_requested(task);
    int can_park = start ? produced != 0
        : wang_resume_can_park(frame->edges, frame->sites, frame->pc, action, &frame->remaining);
    int suspended = can_park && !cancelled && !task->body_failed;
    /* Once unhooked this worker never reads the transferred frame after
     * publishing it or invoking its single release path. The old lease can
     * outlive that frame and however many newer workers it causes. */
    worker->frame = 0;
    frame->worker = 0;
    if (suspended) {
        frame->pc = start ? 1 : action;
        if (start) frame->slots[WANG_RESUME_DEADLINE_SLOT] = produced;
        fs_resume_arm(frame, &ready);
    }
    fs_heap_leave();
    if (!suspended) {
        int failed = start ? action != 0 && (!duration_ok || (!produced && !cancelled))
            : action != 0 && !can_park;
        fs_resume_discard(frame, !tls || failed, &ready);
    }
    fs_dispatch_resumes(ready);
    fs_resume_publish_tail(worker, birth, tid);
    return 0;
}

static void fs_dispatch_resumes(FsResume *ready) {
    while (ready != 0) {
        FsResume *frame = ready;
        ready = frame->next;
        /* Poll old original handles before starting a new physical stage.
         * A timeout can only rotate a claim; never block a dispatch caller. */
        fs_resume_reap_at_dispatch();
        FsTaskRec *task = frame->task;
        fs_heap_enter();
        if (frame->worker || frame->target_link || frame->dormant_link) {
            fs_resume_hold_owner_locked(0);
            fs_heap_leave();
            return; /* no synthetic release/terminal for a contradictory frame */
        }
        int cancelled = fs_task_cancel_requested(task);
        FsResumeWorker *worker = 0;
        if (!cancelled && !fs_resume_worker_fault && !fs_resume_owner_fault &&
            fs_resume_worker_birth != ~(fs_u64)0 && fs_resume_worker_debt != ~(fs_size_t)0) {
            /* Same allocator as wang_rt_alloc, with G already held. No
             * lease allocation for a cancelled or otherwise declined ticket. */
            worker = (FsResumeWorker *)fs_alloc_raw_unlocked(sizeof(FsResumeWorker), 1);
        }
        if (worker) {
            *worker = (FsResumeWorker){0};
            worker->frame = frame;
            worker->birth = ++fs_resume_worker_birth;
            task->worker_id = fs_next_worker_id++;
            worker->thread = CreateThread(0, 0, (fs_ptr)fs_resume_tramp, (fs_ptr)worker, 0, &worker->tid);
            if (worker->thread) {
                frame->worker = worker;
                worker->phase = FS_RESUME_WORKER_RUNNING;
                ++fs_resume_worker_debt;
                if (!worker->tid) fs_resume_hold_owner_locked(worker); /* ambiguous success is owed */
                fs_heap_leave();
                continue; /* neither frame nor worker is ours anymore */
            }
        }
        if (worker) fs_free_unlocked(worker); /* no original OS handle was returned */
        fs_heap_leave();
        fs_resume_discard(frame, !cancelled, &ready);
    }
}

#include "deadline_runtime_fs.inc"
#if defined(WANG_PRIVATE_TYPED_DEADLINE_CUSTODY_PROBE)
#include "typed_deadline_custody_probe.inc"
#endif
#if defined(WANG_PRIVATE_LOCAL_IO_PROBE)
#include "local_io_fs.inc"
#endif

fs_i64 wang_task_after_ms(fs_i64 delay) {
    return fs_deadline_schedule(delay);
}

fs_i64 wang_task_deadline_failure_code(fs_i64 handle) {
    FsTaskRec *task = (FsTaskRec *)(fs_size_t)handle;
    if (task == 0) return 0;
    fs_heap_enter();
    fs_i64 result = task->done && task->terminal_failed ? task->deadline_reason : 0;
    fs_heap_leave();
    return result;
}

fs_i64 wang_task_spawn_resumable(fs_i64 entry, fs_i64 sites, fs_i64 targets, fs_i64 edges,
                                  fs_i64 a0, fs_i64 a1, fs_i64 a2, fs_i64 a3) {
    int starts = (fs_u64)targets == WANG_RESUME_PRODUCED_DEADLINE;
    if (starts ? sites != 1 || edges != 0
        : !wang_resume_valid_plan(sites, (fs_u64)targets, (fs_u64)edges)
          || !wang_resume_distinct((fs_u64)targets, a0, a1, a2, a3)) return 0;
    FsTaskRec *task = (FsTaskRec *)wang_rt_alloc(sizeof(FsTaskRec));
    if (task == 0) return 0;
    FsResume *frame = (FsResume *)wang_rt_alloc(sizeof(FsResume));
    if (frame == 0) {
        wang_rt_free(task);
        return 0;
    }
    /* Arena allocation is not assumed to be zero initialized. */
    wang_memset(task, 0, sizeof(*task));
    task->fallible = 1;
    frame->task = task;
    frame->worker = 0;
    frame->target_link = 0;
    frame->dormant_link = 0;
    frame->entry = (fs_resume_entry)(fs_size_t)entry;
    wang_memset(frame->slots, 0, sizeof(frame->slots));
    frame->pc = starts ? 0 : 1;
    frame->delivery = starts ? FS_RESUME_START : FS_RESUME_WAITING;
    frame->slots[0] = a0;
    frame->slots[1] = a1;
    frame->slots[2] = a2;
    frame->slots[3] = a3;
    frame->next = 0;
    frame->admitted = 0;

    fs_heap_enter();
    unsigned mask = WANG_RESUME_TASK_MASK((fs_u32)targets);
    for (unsigned slot = 0; slot < WANG_RESUME_CAPTURES; ++slot) {
        if (!(mask & (1u << slot))) continue;
        FsTaskRec *target = fs_task_registry;
        while (target != 0 && target != (FsTaskRec *)(fs_size_t)frame->slots[slot]) target = target->registry_next;
        if (target == 0) {
            fs_heap_leave();
            wang_rt_free(frame);
            wang_rt_free(task);
            return 0; /* ownership has not transferred */
        }
    }
    frame->sites = (fs_u32)sites;
    frame->targets = (fs_u64)targets;
    frame->edges = (fs_u64)edges;
    unsigned trips = (unsigned)WANG_RESUME_TRIPS((fs_u32)targets);
    frame->remaining = trips == 0 ? 0 : trips - 1;
    FsTaskRec *parent = fs_cur_task();
    if (parent != 0 && !parent->detached) {
        task->parent = parent;
        ++parent->children;
    }
    task->registry_next = fs_task_registry;
    fs_task_registry = task;
    if (starts && fs_task_tls == 0xffffffffu) fs_task_tls = TlsAlloc();
    if (fs_live_resume >= WANG_MAX_RESUMABLE_TASKS || (starts && fs_task_tls == 0xffffffffu)) {
        fs_heap_leave();
        FsResume *ready = 0;
        fs_resume_discard(frame, 1, &ready);
        fs_dispatch_resumes(ready);
        return (fs_i64)(fs_size_t)task;
    }
    /* Existing captured awaits already have a shared TLS slot. A produced
     * deadline can instead be the very first ready Task in this process. */
    frame->admitted = 1;
    ++fs_live_resume;
    ++fs_pending_workers;
    FsResume *ready = 0;
    if (starts) ready = frame;
    else fs_resume_arm(frame, &ready);
    fs_heap_leave();
    fs_dispatch_resumes(ready);
    return (fs_i64)(fs_size_t)task;
}

fs_i64 wang_task_cancel(fs_i64 h) {
    FsTaskRec *t = (FsTaskRec *)(fs_size_t)h;
    if (t == 0) {
        return 0;
    }
    fs_heap_enter();
    int accepted = !t->done && !fs_task_cancel_requested(t);
    FsResume *discard = 0;
    if (accepted) {
        t->requested = 1;
        discard = fs_resume_collect_cancelled();
    }
    fs_heap_leave();
    fs_resume_discard_batch(discard);
    return accepted;
}

fs_i64 wang_task_join(fs_i64 h) {
    FsTaskRec *t = (FsTaskRec *)(fs_size_t)h;
    if (t == 0) {
        return 0;
    }
    fs_heap_enter();
    for (FsTaskRec *caller = fs_cur_task(); caller != 0; caller = caller->parent) {
        if (caller == t) {
            fs_heap_leave();
            return 0; /* this waiter is itself part of the target */
        }
    }
    fs_heap_leave();
    /* Join is logical. Multiple waiters never claim the OS worker lease. */
    for (;;) {
        fs_heap_enter();
        int done = t->done;
        int ok = !t->terminal_cancelled && !t->terminal_failed;
        int owner_fault = fs_resume_owner_fault;
        int ordinary_fault = fs_ordinary_fault;
        fs_heap_leave();
        if (done) return ok;
        if (owner_fault) {
            /* An ambiguous frame may still owe its logical terminal. Do not
             * fabricate Join(false) or spin forever waiting on that owner. */
            fs_resume_fail_integrity();
            return 0;
        }
        if (fs_task_should_stop()) return 0;
        if (ordinary_fault) {
            /* A corrupt admission can abandon logical terminal debt.
             * Completed targets above still return their immutable Bool;
             * an unresolved waiter cannot trade missing evidence for false
             * or acquire the ordinary worker's original OS handle. */
            fs_ordinary_fail_drain();
            return 0; /* ExitProcess does not return */
        }
        Sleep(1);
    }
}

fs_i64 wang_task_done(fs_i64 h) {
    FsTaskRec *t = (FsTaskRec *)(fs_size_t)h;
    if (t == 0) return 0;
    fs_heap_enter();
    int done = t->done;
    fs_heap_leave();
    return done;
}

fs_i64 wang_task_completed(fs_i64 h) {
    FsTaskRec *t = (FsTaskRec *)(fs_size_t)h;
    if (t == 0) return 0;
    fs_heap_enter();
    int completed = t->done && !t->terminal_cancelled && !t->terminal_failed;
    fs_heap_leave();
    return completed;
}

fs_i64 wang_task_cancelled(fs_i64 h) {
    FsTaskRec *t = (FsTaskRec *)(fs_size_t)h;
    if (t == 0) {
        return 0;
    }
    fs_heap_enter();
    int cancelled = t->done ? t->terminal_cancelled : fs_task_cancel_requested(t);
    fs_heap_leave();
    return cancelled;
}

fs_i64 wang_task_failed(fs_i64 h) {
    FsTaskRec *t = (FsTaskRec *)(fs_size_t)h;
    if (t == 0) return 0;
    fs_heap_enter();
    int failed = t->done && t->terminal_failed;
    fs_heap_leave();
    return failed;
}

fs_i64 wang_task_failure_pending(void) {
    FsTaskRec *t = fs_cur_task();
    if (t == 0) return 0;
    fs_heap_enter();
    int failed = t->body_failed;
    fs_heap_leave();
    return failed;
}

fs_i64 wang_task_record_panic(const char *ptr, fs_i64 len) {
    FsTaskRec *t = fs_cur_task();
    if (t == 0 || !t->fallible) return 0;
    fs_heap_enter();
    int first = !t->body_failed;
    t->body_failed = 1;
    fs_heap_leave();
    if (first) {
        fs_write_to(FS_STD_ERROR, "wang: task panic: ", 18);
        fs_write_to(FS_STD_ERROR, ptr, (fs_size_t)len);
        fs_write_to(FS_STD_ERROR, "\n", 1);
    }
    return 1;
}

static fs_dword fs_task_tramp_impl(fs_ptr raw, int owns_context) {
    /* Only the ordinary CreateThread call can enter this trampoline. Its
     * parameter is the allocated wrapper, never a bare timer/resume record. */
    FsOrdinaryThreadTask *worker = (FsOrdinaryThreadTask *)raw;
    FsTaskRec *t = &worker->task;
    fs_dword tid = GetCurrentThreadId();
    fs_heap_enter();
    fs_u64 birth = worker->lease.birth;
    int admitted = tid && birth && worker->lease.tid == tid && worker->lease.thread &&
        worker->lease.phase == FS_ORDINARY_LEASE_RUNNING;
    if (!admitted) fs_ordinary_fault = 1;
    fs_heap_leave();
    if (!admitted) return 0; /* no user execution or fabricated logical completion */
    if (fs_task_tls != 0xFFFFFFFFu) {
        TlsSetValue(fs_task_tls, (fs_ptr)t);
    }
    t->entry(t->ctx);
    if (fs_task_tls != 0xFFFFFFFFu) {
        TlsSetValue(fs_task_tls, (fs_ptr)0);
    }
    FsResume *ready = 0;
    fs_heap_enter();
    if (owns_context) {
        /* The generated entry has finished with the argument words and
         * released its own captures. Reuse this block before publishing
         * the body result, without retiring the observer or OS lease. */
        fs_ptr context = t->ctx;
        t->ctx = 0;
        fs_free_unlocked(context);
    }
    fs_task_finish(t, &ready);
    if (t->detached) {
        wang_rt_free(t->ctx);
        t->ctx = 0;
        /* The worker's embedded lease remains live until a real OS signal. */
    }
    --fs_pending_workers;
    fs_heap_leave();
    fs_dispatch_resumes(ready);
    fs_ordinary_publish_tail(worker, birth, tid);
    return 0;
}

static fs_dword fs_task_tramp(fs_ptr raw) {
    return fs_task_tramp_impl(raw, 0);
}

static fs_dword fs_task_tramp_owned_ctx(fs_ptr raw) {
    return fs_task_tramp_impl(raw, 1);
}

/* A token is a single 64-bit flag on the shared arena: 0 = live, 1 = cancelled.
 * Every task launched with it polls the flag at its blocking safe points. */
fs_i64 wang_token_new(void) {
    fs_i64 *flag = (fs_i64 *)wang_rt_alloc(sizeof(fs_i64));
    if (flag == 0) {
        return 0;
    }
    *flag = 0;
    return (fs_i64)(fs_size_t)flag;
}

fs_i64 wang_token_cancel(fs_i64 h) {
    if (h == 0) {
        return 0;
    }
    fs_heap_enter();
    fs_i64 *flag = (fs_i64 *)(fs_size_t)h;
    int accepted = *flag == 0;
    *flag = 1;
    FsResume *discard = accepted ? fs_resume_collect_cancelled() : 0;
    fs_heap_leave();
    fs_resume_discard_batch(discard);
    return accepted;
}

fs_i64 wang_token_cancelled(fs_i64 h) {
    if (h == 0) {
        return 0;
    }
    fs_heap_enter();
    int cancelled = *(fs_i64 *)(fs_size_t)h != 0;
    fs_heap_leave();
    return cancelled;
}

fs_i64 wang_token_check(fs_i64 h) {
    if (h == 0) {
        return 0;
    }
    fs_heap_enter();
    int cancelled = *(fs_i64 *)(fs_size_t)h != 0;
    FsTaskRec *t = fs_cur_task();
    FsResume *discard = 0;
    if (cancelled && t != 0 && !t->requested) {
        t->requested = 1;
        discard = fs_resume_collect_cancelled();
    }
    fs_heap_leave();
    fs_resume_discard_batch(discard);
    /* A normal main-thread call (including one in a helper) has no task TLS
     * for the generated cancellation edge. Report the same runtime error as
     * the VM rather than returning an ignored flag and running the suffix.
     * Report after dropping the heap gate; task frames still clean up via
     * the existing native cancellation path. */
    if (cancelled && t == 0) {
        static const char message[] = "cancellation token was cancelled";
        wang_fail(message, sizeof(message) - 1);
    }
    return cancelled;
}

fs_i64 wang_cancel_check(void) {
    FsTaskRec *t = fs_cur_task();
    if (t == 0) {
        return 0;
    }
    return fs_task_should_stop() ? 1 : 0;
}
/* Real wall clock and sleep. These used to be no-op stubs, so every AOT
 * program that timed its own work printed `ms=0` and every `time.sleep_ms`
 * returned immediately. GetSystemTimeAsFileTime is a VDSO-fast kernel32 call
 * and needs no CRT import. */
void wang_sleep_ms(fs_i64 ms) {
    while (ms > 0) {
        fs_i64 step = ms > 10 ? 10 : ms;
        Sleep((fs_dword)step);
        ms -= step;
        /* Cancellation safe point: the task ends itself here, which is what
         * the interpreter does at scheduler yield points. */
        if (fs_task_should_stop()) {
            return;
        }
    }
}

fs_i64 wang_now_ms(void) {
    unsigned int ft[2];
    GetSystemTimeAsFileTime(ft);
    fs_u64 v = ((fs_u64)ft[1] << 32) | (fs_u64)ft[0];
    return (fs_i64)(v / 10000ULL - 11644473600000ULL);
}

#include "clock_us.h"

/* Only linked into images that call Time.NowUs. Publish one process-local
 * first-read epoch without adding a scheduler/heap lock or startup work.
 * QPC's frequency is stable for the lifetime of the system. */
extern fs_i64 _InterlockedCompareExchange64(volatile fs_i64 *dst, fs_i64 value, fs_i64 expected);
#pragma intrinsic(_InterlockedCompareExchange64)
static volatile fs_i64 fs_clock_origin = -1;

static void fs_clock_unavailable(void) {
    static const char message[] = "wang: monotonic performance counter unavailable\n";
    fs_write_to(FS_STD_ERROR, message, sizeof(message) - 1);
    ExitProcess(1);
}

fs_i64 wang_now_us(void) {
    fs_i64 now, frequency;
    if (!QueryPerformanceFrequency(&frequency) || frequency <= 0 ||
        !QueryPerformanceCounter(&now) || now < 0) {
        fs_clock_unavailable();
        return 0;
    }

    fs_i64 origin = _InterlockedCompareExchange64(&fs_clock_origin, now, -1);
    if (origin == -1) return 0;
    /* A concurrent first reader can publish a sample newer than ours.
     * Resample against that epoch instead of subtracting a negative delta. */
    if (now < origin && !QueryPerformanceCounter(&now)) {
        fs_clock_unavailable();
        return 0;
    }
    if (now <= origin) return 0;
    return wang_qpc_elapsed_us((fs_u64)now - (fs_u64)origin, (fs_u64)frequency);
}

/* Test-harness state, mirroring the hosted runtime below. Inside a test the
 * failure is recorded and control returns to the wrapper (the native model has
 * no exceptions to unwind); standalone programs exit with status 1. */
static volatile int wang_test_active = 0;
static volatile int wang_test_failed = 0;
static char wang_test_msg[1024];
static const char *wang_fail_loc_ptr = 0;
static fs_size_t wang_fail_loc_len = 0;

/* Compile-time `file:line` recorded by the lowering just before a trapping
 * helper call. Read only by wang_fail; no native debug table is required. */
void wang_set_loc(const char *ptr, fs_size_t len) {
    wang_fail_loc_ptr = ptr;
    wang_fail_loc_len = len;
}

void wang_fail(const char *ptr, fs_size_t len) {
    if (wang_test_active) {
        /* Keep the first cause, even when a C helper reports twice. */
        if (wang_test_failed) return;
        fs_size_t n = len;
        if (n >= sizeof(wang_test_msg)) {
            n = sizeof(wang_test_msg) - 1;
        }
        if (ptr != 0 && n != 0) {
            wang_memcpy(wang_test_msg, ptr, n);
        }
        wang_test_msg[n] = '\0';
        wang_test_failed = 1;
        return;
    }
    fs_write_to(FS_STD_ERROR, "wang: ", 6);
    if (wang_fail_loc_ptr != 0 && wang_fail_loc_len != 0) {
        if (ptr != 0 && len != 0 && ptr[0] == '[') {
            /* Preserve the leading `[CODE]`, then insert `loc: `. */
            fs_size_t code_end = 0;
            while (code_end < len && ptr[code_end] != ']') code_end++;
            fs_write_to(FS_STD_ERROR, ptr, code_end + 1);
            fs_write_to(FS_STD_ERROR, " ", 1);
            fs_write_to(FS_STD_ERROR, wang_fail_loc_ptr, wang_fail_loc_len);
            fs_write_to(FS_STD_ERROR, ": ", 2);
            fs_size_t rest = code_end + 1;
            if (rest < len && ptr[rest] == ' ') rest++;
            fs_write_to(FS_STD_ERROR, ptr + rest, len - rest);
        } else {
            fs_write_to(FS_STD_ERROR, wang_fail_loc_ptr, wang_fail_loc_len);
            fs_write_to(FS_STD_ERROR, ": ", 2);
            fs_write_to(FS_STD_ERROR, ptr, len);
        }
    } else {
        fs_write_to(FS_STD_ERROR, ptr, len);
    }
    fs_write_to(FS_STD_ERROR, "\n", 1);
    ExitProcess(1);
}

/* Per-case wrapper called from the test harness main. Returns 0 when the
 * case passed, 1 when it recorded a failure -- the return type is fs_i32 to
 * match the I32 the Cranelift harness declares for `wang_test_run`.
 *
 * Output goes through the freestanding WriteFile helpers rather than stdio:
 * this object is compiled /Zl /DWANG_FREESTANDING with no C runtime, so the
 * hosted `printf` / `fprintf` paths below are not even in the image. The
 * split is deliberate and matches the hosted runtime: the diagnostic rides
 * stderr, the `test <name> ...` line rides stdout, which is what
 * `wang test --native` parses to count ok / FAILED. */
fs_i32 wang_test_run(const char *name, void (*fn)(void)) {
    fs_size_t nlen = wang_strlen(name);

    /* The generated harness opened this case before initializing globals. */
    if (!wang_test_failed) fn();
    wang_test_active = 0;

    if (wang_test_failed) {
        fs_size_t mlen = 0;
        while (wang_test_msg[mlen] != '\0' && mlen < sizeof(wang_test_msg)) {
            mlen++;
        }
        fs_write_to(FS_STD_ERROR, wang_test_msg, mlen);
        fs_write_to(FS_STD_ERROR, "\n", 1);
        fs_write(WANG_TEST_ROW, sizeof(WANG_TEST_ROW) - 1);
        fs_write(name, nlen);
        fs_write(" ... FAILED\n", 12);
        return 1;
    }
    fs_write(WANG_TEST_ROW, sizeof(WANG_TEST_ROW) - 1);
    fs_write(name, nlen);
    fs_write(" ... ok\n", 8);
    return 0;
}

/* Hex decoding shares the text/byte boundary in runtime_types.c. */
WangStr *wang_hex_encode(const WangStr *s) {
    static const char digits[] = "0123456789abcdef";
    fs_size_t len = s == 0 ? 0 : s->len;
    WangStr *out = fs_str_alloc(len * 2u);
    if (out == 0) {
        return 0;
    }
    for (fs_size_t i = 0; i < len; i++) {
        unsigned char b = (unsigned char)s->data[i];
        out->data[2 * i] = digits[b >> 4];
        out->data[2 * i + 1] = digits[b & 15];
    }
    out->data[2 * len] = '\0';
    return out;
}

#include "plugin_windows.inc"


// One-shot native Task<int32> lane. These are compiler-private COFF
// symbols, not a Task handle, plugin ABI, or alternate Boolean Join.
enum {
    FS_I32_COMPLETED = 1, FS_I32_CANCELLED, FS_I32_FAILED, FS_I32_TIMEOUT,
    FS_I32_STATE, FS_I32_OWNER, FS_I32_ADMISSION
};
enum { FS_I32_OFF, FS_I32_ARMED, FS_I32_RUNNING, FS_I32_PUBLISHED, FS_I32_RETIRED, FS_I32_REFUSED };
#define FS_I32_TICKET 1u /* one generation per process; never interpreted as an address */
#define FS_I32_WAIT_MS 2000u
#define FS_I32_DRAIN_MS 2000u

typedef fs_i64 (*fs_i32_leaf)(fs_i64 capture);
static struct {
    FsTaskRec task; /* supplies the existing fallible/checkpoint TLS, not a public record */
    fs_dword startup_tid;
    fs_dword worker_tid;
    fs_handle worker; /* exact original handle; only the startup thread may claim it */
    fs_i32_leaf entry;
    fs_i32 capture;
    fs_u64 terminal;
    unsigned phase;
} fs_typed_i32;

static fs_u64 fs_i32_packet(unsigned status, fs_i32 value) {
    return ((fs_u64)status << 32) | (status == FS_I32_COMPLETED ? (fs_u32)value : 0u);
}

static int fs_i32_root(void) {
    return fs_typed_i32.startup_tid && GetCurrentThreadId() == fs_typed_i32.startup_tid
        && fs_cur_task() == 0;
}

static void fs_i32_fatal(fs_u64 tag) {
    const char *code;
    switch (tag) {
        case FS_I32_CANCELLED: code = "E_TYPED_TASK_CANCELLED"; break;
        case FS_I32_FAILED: code = "E_TYPED_TASK_FAILED"; break;
        case FS_I32_TIMEOUT: code = "E_TYPED_TASK_TIMEOUT"; break;
        case FS_I32_OWNER: code = "E_TYPED_TASK_OWNER"; break;
        case FS_I32_ADMISSION: code = "E_TYPED_TASK_ADMISSION"; break;
        default: code = "E_TYPED_TASK_STATE"; break;
    }
    fs_write_to(FS_STD_ERROR, code, wang_strlen(code));
    fs_write_to(FS_STD_ERROR, "\n", 1);
    // No live lease is freed on an integrity failure or exhausted grace.
    // It remains owed until the process exits; no fabricated completion.
    ExitProcess(1);
}

fs_u64 wang_task_i32_root_enter(void) {
    if (!fs_i32_root()) return 0;
    fs_heap_enter();
    int admissible = fs_typed_i32.phase == FS_I32_OFF && !fs_pending_workers
        && !fs_ordinary_debt && !fs_resume_worker_debt && !fs_task_registry;
    if (admissible) fs_typed_i32.phase = FS_I32_ARMED;
    fs_heap_leave();
    return admissible ? 1u : 0u;
}

static fs_dword fs_i32_worker(fs_ptr witness) {
    fs_dword tid = GetCurrentThreadId();
    fs_heap_enter();
    int admitted = witness == (fs_ptr)&fs_typed_i32 && tid && tid == fs_typed_i32.worker_tid
        && fs_typed_i32.phase == FS_I32_RUNNING && fs_typed_i32.worker && fs_typed_i32.entry;
    int cancelled = fs_typed_i32.task.requested;
    fs_heap_leave();
    if (!admitted) return 0; /* physical signal without terminal is an integrity fault */

    int entered = !cancelled && TlsSetValue(fs_task_tls, &fs_typed_i32.task);
    fs_i64 value = entered ? fs_typed_i32.entry((fs_i64)fs_typed_i32.capture) : 0;
    int cleared = !entered || TlsSetValue(fs_task_tls, 0);

    fs_heap_enter();
    FsTaskRec *task = &fs_typed_i32.task;
    unsigned status;
    if (!cleared || task->children || task->waiters || task->parent) {
        status = FS_I32_STATE;
    } else if (task->body_failed || task->child_failed) {
        status = FS_I32_FAILED;
    } else if (task->requested || task->child_cancelled) {
        status = FS_I32_CANCELLED;
    } else if (!entered || value < (-2147483647LL - 1) || value > 2147483647LL) {
        status = FS_I32_STATE;
    } else {
        status = FS_I32_COMPLETED;
    }
    fs_typed_i32.terminal = fs_i32_packet(status, status == FS_I32_COMPLETED ? (fs_i32)value : 0);
    fs_typed_i32.phase = FS_I32_PUBLISHED;
    fs_heap_leave();
    return 0;
}

fs_u64 wang_task_i32_submit(fs_u64 entry, fs_i32 capture) {
    if (!fs_i32_root() || !entry) return 0;
    fs_heap_enter();
    if (fs_typed_i32.phase != FS_I32_ARMED || fs_pending_workers || fs_ordinary_debt
        || fs_resume_worker_debt || fs_task_registry) {
        fs_heap_leave();
        return 0;
    }
    if (fs_task_tls == 0xffffffffu) fs_task_tls = TlsAlloc();
    if (fs_task_tls == 0xffffffffu || fs_next_worker_id == 0x7fffffffffffffffLL) {
        fs_heap_leave();
        return 0;
    }
    fs_typed_i32.entry = (fs_i32_leaf)(fs_size_t)entry;
    fs_typed_i32.capture = capture;
    fs_typed_i32.task.worker_id = fs_next_worker_id++;
    fs_typed_i32.task.fallible = 1;
    fs_typed_i32.worker = CreateThread(0, 0, (fs_ptr)fs_i32_worker,
        &fs_typed_i32, 0, &fs_typed_i32.worker_tid);
    if (!fs_typed_i32.worker) {
        fs_typed_i32.phase = FS_I32_REFUSED; /* failed admission cannot be retried */
        fs_heap_leave();
        return 0;
    }
    // Even a contradictory zero tid still owes the original returned handle.
    fs_typed_i32.phase = FS_I32_RUNNING;
    fs_heap_leave();
    return FS_I32_TICKET;
}

// Only the startup thread can call this, after a one-shot root grant.
// Claim/retire only from the actual returned handle, never from a task
// counter, stale id, notification, or transient logical terminal.
static fs_u64 fs_i32_drain(fs_handle worker, unsigned reason, fs_dword grace) {
    if (!worker || WaitForSingleObject(worker, grace) != 0) {
        fs_i32_fatal(reason == FS_I32_TIMEOUT ? FS_I32_TIMEOUT : FS_I32_STATE);
        return fs_i32_packet(FS_I32_STATE, 0);
    }
    fs_heap_enter();
    int matches = fs_typed_i32.worker == worker;
    fs_u64 terminal = fs_typed_i32.phase == FS_I32_PUBLISHED
        ? fs_typed_i32.terminal : fs_i32_packet(FS_I32_STATE, 0);
    fs_heap_leave();
    if (!matches || !CloseHandle(worker)) {
        fs_i32_fatal(FS_I32_STATE);
        return fs_i32_packet(FS_I32_STATE, 0);
    }
    fs_heap_enter();
    fs_typed_i32.worker = 0;
    fs_typed_i32.worker_tid = 0;
    fs_typed_i32.entry = 0;
    fs_typed_i32.capture = 0;
    fs_typed_i32.phase = FS_I32_RETIRED;
    fs_heap_leave();
    return reason ? fs_i32_packet(reason, 0) : terminal;
}

static fs_u64 fs_i32_observe(fs_u64 ticket, fs_dword budget, fs_dword grace) {
    if (!fs_i32_root()) return fs_i32_packet(FS_I32_OWNER, 0);
    fs_u64 start = GetTickCount64();
    for (;;) {
        fs_heap_enter();
        unsigned phase = fs_typed_i32.phase;
        fs_handle worker = fs_typed_i32.worker;
        if (ticket != FS_I32_TICKET || (phase != FS_I32_RUNNING && phase != FS_I32_PUBLISHED)) {
            fs_heap_leave();
            return fs_i32_packet(FS_I32_STATE, 0);
        }
        if (phase == FS_I32_PUBLISHED) { /* committed terminal wins over timeout */
            fs_heap_leave();
            return fs_i32_drain(worker, 0, grace);
        }
        if (!fs_typed_i32.worker_tid) {
            fs_heap_leave();
            return fs_i32_drain(worker, FS_I32_STATE, grace);
        }
        if (GetTickCount64() - start >= budget) {
            fs_typed_i32.task.requested = 1;
            fs_heap_leave();
            return fs_i32_drain(worker, FS_I32_TIMEOUT, grace);
        }
        fs_heap_leave();
        // Notice a physically exited worker with no publication as STATE,
        // rather than letting a missing terminal masquerade as a deadline.
        fs_dword waited = WaitForSingleObject(worker, 1);
        if (waited == 0) return fs_i32_drain(worker, 0, grace);
        if (waited != 258u) { /* WAIT_TIMEOUT is the only retryable result */
            fs_i32_fatal(FS_I32_STATE);
            return fs_i32_packet(FS_I32_STATE, 0);
        }
    }
}

fs_u64 wang_task_i32_observe(fs_u64 ticket) {
    return fs_i32_observe(ticket, FS_I32_WAIT_MS, FS_I32_DRAIN_MS);
}

// Requires the matching checked native frame/startup owner and a separately
// qualified Win64 FS runtime object. Stock assets and synchronous callers do
// not enable or import this compiler-private COFF protocol.
#ifdef WANG_WIN64_TYPED_READY_V1
enum { FS_I32_READY_PENDING_V1 = 8 };
fs_u64 wang_task_i32_poll_ready_v1(fs_u64 ticket) {
    if (!fs_i32_root()) return fs_i32_packet(FS_I32_OWNER, 0);
    if (ticket != FS_I32_TICKET) return fs_i32_packet(FS_I32_STATE, 0);

    // Only the serial startup thread assigns/removes the returned handle.
    // The worker only reads it. Do not inspect its phase or unpublished
    // scalar here, and do not take the heap gate while it is still running.
    fs_handle worker = fs_typed_i32.worker;
    if (!worker) return fs_i32_packet(FS_I32_STATE, 0);
    fs_dword signal = WaitForSingleObject(worker, 0);
    if (signal == 258u) return fs_i32_packet(FS_I32_READY_PENDING_V1, 0);
    if (signal != 0) {
        // Observation did not prove retirement. Do not close, clear, or
        // fabricate an outcome; the existing fatal owner still owes it.
        return fs_i32_packet(FS_I32_STATE, 0);
    }
    // This original thread handle has naturally signalled. A thread signal
    // cannot become unsignalled; drain rechecks it with zero grace, then
    // reads the terminal, closes exactly this handle, and consumes the slot.
    return fs_i32_drain(worker, 0, 0);
}

void wang_task_i32_fail(fs_u64 status_tag);

/* Internal roles emitted from the same checked Build. The prefix writes
   exactly the compiler-declared dense live words; the suffix reads only
   those and the signed result. Neither receives a Task token. */
typedef void (*fs_i32_frame_prefix)(fs_i32 *);
typedef fs_i32 (*fs_i32_frame_resume)(const fs_i32 *, fs_i32);
#define FS_I32_FRAME_WORDS_V1 12u

static void fs_i32_frame_clear_v1(volatile fs_i32 *words) {
    for (unsigned i = 0; i < FS_I32_FRAME_WORDS_V1; ++i) words[i] = 0;
}

/* Called only by the generated main bridge of the existing typed CRT
   owner. Its callbacks are link-time local, not registry/user callbacks. */
fs_i32 wang_task_i32_run_frame_v1(fs_u64 entry, fs_i32 capture, fs_u64 prefix,
        fs_u64 resume, fs_u64 word_count) {
    if (!fs_i32_root()) {
        fs_i32_fatal(FS_I32_OWNER);
        return 0;
    }
    if (!entry || !prefix || !resume || !word_count || word_count > FS_I32_FRAME_WORDS_V1
        || !wang_task_i32_root_enter()) {
        wang_task_i32_fail(FS_I32_ADMISSION);
        return 0;
    }
    fs_i32 words[FS_I32_FRAME_WORDS_V1];
    fs_i32_frame_clear_v1(words);
    ((fs_i32_frame_prefix)(fs_size_t)prefix)(words);
    fs_u64 ticket = wang_task_i32_submit(entry, capture);
    if (!ticket) {
        fs_i32_frame_clear_v1(words);
        wang_task_i32_fail(FS_I32_ADMISSION);
        return 0;
    }

    fs_u64 packet = wang_task_i32_poll_ready_v1(ticket);
    unsigned status = (unsigned)(packet >> 32);
    if (status == FS_I32_READY_PENDING_V1) {
        // No Wang frame occupies this wait: the prefix call has returned.
        // Wait on the original handle once, never spin on logical readiness.
        fs_handle original = fs_typed_i32.worker;
        fs_dword waited = original ? WaitForSingleObject(original, FS_I32_WAIT_MS) : 0xffffffffu;
        if (waited == 0 || waited == 258u) {
            packet = wang_task_i32_poll_ready_v1(ticket);
            status = (unsigned)(packet >> 32);
            if (status == FS_I32_READY_PENDING_V1) {
                status = waited == 258u ? FS_I32_TIMEOUT : FS_I32_STATE;
            }
        } else {
            status = FS_I32_STATE;
        }
    }
    if (status != FS_I32_COMPLETED) {
        fs_i32_frame_clear_v1(words);
        // Requests cancellation and drains the same original handle if it
        // remains owed. Failed or cancelled typed results do not run PC1.
        wang_task_i32_fail(status);
        return 0;
    }
    if (fs_typed_i32.worker != 0) {
        fs_i32_frame_clear_v1(words);
        wang_task_i32_fail(FS_I32_STATE);
        return 0;
    }
    fs_u32 bits = (fs_u32)packet;
    fs_i32 value = bits <= 0x7fffffffu ? (fs_i32)bits : -1 - (fs_i32)(~bits);
    fs_i32 answer = ((fs_i32_frame_resume)(fs_size_t)resume)(words, value);
    fs_i32_frame_clear_v1(words);
    return answer;
}
#endif

void wang_task_i32_fail(fs_u64 status_tag) {
    if (!fs_i32_root()) return;
    fs_heap_enter();
    fs_handle worker = fs_typed_i32.worker;
    if (worker) fs_typed_i32.task.requested = 1;
    fs_heap_leave();
    if (worker) fs_i32_drain(worker, status_tag == FS_I32_TIMEOUT ? FS_I32_TIMEOUT : FS_I32_STATE,
        FS_I32_DRAIN_MS);
    fs_i32_fatal(status_tag);
}

/* PE entry stub: call the generated `main` (argc, argv) and exit with its code. */
extern fs_i32 main(fs_i32, char **);
void mainCRTStartup(void) {
    fs_i32 code = main(0, (char **)0);
    char gate[8];
    if (GetEnvironmentVariableA("WANG_AOT_MEMSTATS", gate, sizeof(gate)) > 0 &&
        gate[0] == '1') {
        fs_report_memstats();
    }
    ExitProcess((fs_u32)code);
}

/* Selected only by the verified typed root's Win64 FS self-linker. */
void wang_typed_mainCRTStartup(void) {
    fs_typed_i32.startup_tid = GetCurrentThreadId();
    fs_i32 code = main(0, (char **)0);
    fs_heap_enter();
    unsigned typed_phase = fs_typed_i32.phase;
    int owes_worker = fs_typed_i32.worker != 0;
    fs_heap_leave();
    if (owes_worker || typed_phase != FS_I32_RETIRED) {
        wang_task_i32_fail(typed_phase == FS_I32_REFUSED ? FS_I32_ADMISSION : FS_I32_STATE);
    }
    char gate[8];
    if (GetEnvironmentVariableA("WANG_AOT_MEMSTATS", gate, sizeof(gate)) > 0 &&
        gate[0] == '1') {
        fs_report_memstats();
    }
    ExitProcess((fs_u32)code);
}

#else
static size_t rt_capacity_for(size_t need) {
    if (need < 8) {
        return 8;
    }
    size_t p = 8;
    while (p < need) {
        p *= 2;
    }
    return p;
}

static WangStr *wang_str_alloc_cap(size_t len, size_t cap) {
    WangStr *s = (WangStr *)malloc(sizeof(WangStr));
    if (s == NULL) {
        fputs("wang: out of memory\n", stderr);
        abort();
    }
    rt_record_alloc(sizeof(WangStr));
    s->data = (char *)malloc(cap + 1);
    if (s->data == NULL) {
        fputs("wang: out of memory\n", stderr);
        abort();
    }
    rt_record_alloc(cap + 1);
    s->len = len;
    s->cap = cap;
    s->owner_len = 0;
    s->owner = 0;
    s->data[len] = '\0';
    return s;
}

static WangStr *wang_str_alloc(size_t len) {
    return wang_str_alloc_cap(len, len);
}

/* The hosted backend owns the same two-block string layout as freestanding,
 * but must release both allocations with its own allocator. */
void wang_rt_free_str(void *ptr) {
    WangStr *s = (WangStr *)ptr;
    if (s == NULL) return;
    if (s->data != NULL) {
        rt_record_free(s->cap + 1);
        free(s->data);
    }
    rt_record_free(sizeof(WangStr));
    free(s);
}

WangStr *wang_str_new(const char *ptr, size_t len) {
    WangStr *s = wang_str_alloc(len);
    if (len != 0 && ptr != NULL) {
        memcpy(s->data, ptr, len);
    }
    return s;
}

/* Concatenation mirrors the freestanding lifecycle contract: the previous
 * binding passed as `a` is dead after this call. Append in place when spare
 * capacity exists; otherwise allocate a doubling-capacity string and release
 * the previous left operand. Bytes are copied out before freeing, so an
 * `a == b` self-alias cannot read freed memory. */
WangStr *wang_str_concat(const WangStr *a, const WangStr *b) {
    size_t alen = a == NULL ? 0 : a->len;
    size_t blen = b == NULL ? 0 : b->len;
    size_t need = alen + blen;
    if (a != NULL) {
        WangStr *ma = (WangStr *)a;
        if (ma->cap >= need) {
            if (blen != 0) {
                memcpy(ma->data + alen, b->data, blen);
            }
            ma->len = need;
            ma->data[need] = '\0';
            return ma;
        }
        WangStr *s = wang_str_alloc_cap(need, rt_capacity_for(need));
        if (alen != 0) {
            memcpy(s->data, a->data, alen);
        }
        if (blen != 0) {
            memcpy(s->data + alen, b->data, blen);
        }
        rt_record_free(a->len + 1);
        free(a->data);
        rt_record_free(sizeof(WangStr));
        free((void *)a);
        return s;
    }
    WangStr *s = wang_str_alloc_cap(need, rt_capacity_for(need));
    if (blen != 0) {
        memcpy(s->data, b->data, blen);
    }
    return s;
}

WangStr *wang_str_from_int(int64_t value) {
    char buf[32];
    int n = snprintf(buf, sizeof(buf), "%lld", (long long)value);
    return wang_str_new(buf, (size_t)(n < 0 ? 0 : n));
}

WangStr *wang_str_from_float(double value) {
    /* Same formatter as the freestanding lane, so every backend prints the
     * interpreter's shortest round-tripping decimal (never %.15g, which
     * truncates and spells Inf/NaN differently). */
    char buf[512];
    int n = rt_fmt_float(value, buf, (int)sizeof(buf));
    return wang_str_new(buf, (size_t)(n < 0 ? 0 : n));
}

WangStr *wang_str_from_bool(int64_t value) {
    return value != 0 ? wang_str_new("true", 4) : wang_str_new("false", 5);
}

WangStr *wang_hex_encode(const WangStr *s) {
    size_t len = s == NULL ? 0 : s->len;
    WangStr *out = wang_str_alloc(len * 2);
    static const char digits[] = "0123456789abcdef";
    for (size_t i = 0; i < len; i++) {
        unsigned char b = (unsigned char)s->data[i];
        out->data[2 * i] = digits[b >> 4];
        out->data[2 * i + 1] = digits[b & 15];
    }
    out->data[2 * len] = '\0';
    return out;
}

int64_t wang_str_eq(const WangStr *a, const WangStr *b) {
    size_t alen = a == NULL ? 0 : a->len;
    size_t blen = b == NULL ? 0 : b->len;
    if (alen != blen) {
        return 0;
    }
    if (alen == 0) {
        return 1;
    }
    return memcmp(a->data, b->data, alen) == 0 ? 1 : 0;
}

int64_t wang_str_cmp(const WangStr *a, const WangStr *b) {
    size_t alen = a == NULL ? 0 : a->len;
    size_t blen = b == NULL ? 0 : b->len;
    size_t common = alen < blen ? alen : blen;
    int cmp = common == 0 ? 0 : memcmp(a->data, b->data, common);
    if (cmp != 0) {
        return cmp < 0 ? -1 : 1;
    }
    if (alen == blen) {
        return 0;
    }
    return alen < blen ? -1 : 1;
}

void wang_print_str(const WangStr *s) {
    rt_set_std_binary();
    if (s != NULL && s->len != 0) {
        fwrite(s->data, 1, s->len, stdout);
    }
    fflush(stdout);
}

void wang_println_str(const WangStr *s) {
#if defined(_WIN32)
    _lock_file(stdout);
#else
    flockfile(stdout);
#endif
    wang_print_str(s);
    fputc('\n', stdout);
    fflush(stdout);
#if defined(_WIN32)
    _unlock_file(stdout);
#else
    funlockfile(stdout);
#endif
}

void wang_print_int(int64_t value) {
    printf("%lld", (long long)value);
    fflush(stdout);
}

void wang_println_int(int64_t value) {
    printf("%lld\n", (long long)value);
    fflush(stdout);
}

void wang_print_float(double value) {
    WangStr *s = wang_str_from_float(value);
    wang_print_str(s);
    wang_rt_free_str(s);
}

void wang_println_float(double value) {
    WangStr *s = wang_str_from_float(value);
    wang_println_str(s);
    wang_rt_free_str(s);
}

void wang_print_bool(int64_t value) {
    fputs(value != 0 ? "true" : "false", stdout);
    fflush(stdout);
}

void wang_println_bool(int64_t value) {
    fputs(value != 0 ? "true\n" : "false\n", stdout);
    fflush(stdout);
}

void wang_panic(const char *ptr, size_t len) {
    rt_set_std_binary();
    fputs("wang: ", stderr);
    if (ptr != NULL && len != 0) {
        fwrite(ptr, 1, len, stderr);
    }
    fputc('\n', stderr);
    fflush(stderr);
    abort();
}

static volatile int wang_test_active = 0;
static volatile int wang_test_failed = 0;
static char wang_test_msg[1024];
static const char *wang_fail_loc_ptr = 0;
static size_t wang_fail_loc_len = 0;

/* Compile-time `file:line` recorded by the lowering just before a trapping
 * helper call. Read only by wang_fail; no native debug table is required. */
void wang_set_loc(const char *ptr, size_t len) {
    wang_fail_loc_ptr = ptr;
    wang_fail_loc_len = len;
}

/* Assertion / panic failure entry from compiled Wang code. Inside a test
 * binary the diagnostic and failure flag are recorded; execution returns
 * normally to the harness wrapper (the native model has no exceptions to
 * unwind). Standalone programs exit with status 1.
 */
void wang_fail(const char *ptr, size_t len) {
    if (wang_test_active) {
        /* Keep the first cause, even when a C helper reports twice. */
        if (wang_test_failed) return;
        size_t n = len;
        if (n >= sizeof(wang_test_msg)) {
            n = sizeof(wang_test_msg) - 1;
        }
        if (ptr != NULL && n != 0) {
            memcpy(wang_test_msg, ptr, n);
        }
        wang_test_msg[n] = '\0';
        wang_test_failed = 1;
        return;
    }
    fputs("wang: ", stderr);
    if (wang_fail_loc_ptr != NULL && wang_fail_loc_len != 0) {
        if (ptr != NULL && len != 0 && ptr[0] == '[') {
            size_t code_end = 0;
            while (code_end < len && ptr[code_end] != ']') code_end++;
            fwrite(ptr, 1, code_end + 1, stderr);
            fputc(' ', stderr);
            fwrite(wang_fail_loc_ptr, 1, wang_fail_loc_len, stderr);
            fputs(": ", stderr);
            size_t rest = code_end + 1;
            if (rest < len && ptr[rest] == ' ') rest++;
            fwrite(ptr + rest, 1, len - rest, stderr);
        } else {
            fwrite(wang_fail_loc_ptr, 1, wang_fail_loc_len, stderr);
            fputs(": ", stderr);
            fwrite(ptr, 1, len, stderr);
        }
    } else if (ptr != NULL && len != 0) {
        fwrite(ptr, 1, len, stderr);
    }
    fputc('\n', stderr);
    fflush(stderr);
    exit(1);
}

/* Per-case wrapper called from the test harness main. Returns 0 when the
 * case passed, 1 when it recorded a failure.
 */
int wang_test_run(const char *name, void (*fn)(void)) {
    /* The generated harness opened this case before initializing globals. */
    if (!wang_test_failed) fn();
    wang_test_active = 0;
    if (wang_test_failed) {
        fprintf(stderr, "%s\n", wang_test_msg);
        fflush(stderr);
        printf(WANG_TEST_ROW "%s ... FAILED\n", name);
        fflush(stdout);
        return 1;
    }
    printf(WANG_TEST_ROW "%s ... ok\n", name);
    fflush(stdout);
    return 0;
}

#ifdef WANG_PLUGINS
#if defined(_WIN32)
#include <windows.h>
typedef unsigned int (*WangAbiVersionFn)(void);
typedef int (*WangRunFn)(const char *);
#else
#include <dlfcn.h>
#include <fcntl.h>
#include <limits.h>
#include <time.h>
#include <unistd.h>
typedef unsigned int (*WangAbiVersionFn)(void);
typedef int (*WangRunFn)(const char *);
#endif

#ifdef WANG_HOST_APPENDED
/* The CLI appends the matching host runtime to the AOT executable:
 * [host bytes][u64 little-endian length]["WANGHOST"]. Nothing is compiled
 * into the object, so the build cache stays small. The trailer is only read
 * when WANG_PLUGIN is set. */
#include <errno.h>
#if defined(__APPLE__)
#include <mach-o/dyld.h>
#endif

static uint64_t wang_host_le64(const unsigned char *p) {
    uint64_t value = 0;
    for (int i = 7; i >= 0; --i) {
        value = (value << 8) | (uint64_t)p[i];
    }
    return value;
}

static int wang_self_path(char *path, size_t cap) {
#if defined(_WIN32)
    DWORD n = GetModuleFileNameA(NULL, path, (DWORD)cap);
    return (n > 0 && (size_t)n < cap) ? 0 : -1;
#elif defined(__APPLE__)
    uint32_t size = (uint32_t)cap;
    return _NSGetExecutablePath(path, &size) == 0 ? 0 : -1;
#else
    ssize_t n = readlink("/proc/self/exe", path, cap - 1);
    if (n <= 0 || (size_t)n >= cap) {
        return -1;
    }
    path[n] = '\0';
    return 0;
#endif
}

static int wang_host_open(unsigned long long *length, FILE **source) {
    char self[4096];
    if (wang_self_path(self, sizeof(self)) != 0) {
        fprintf(stderr, "wang: cannot resolve the AOT executable: %s\n", strerror(errno));
        return -1;
    }
    FILE *file = fopen(self, "rb");
    if (file == NULL) {
        fprintf(stderr, "wang: cannot open %s: %s\n", self, strerror(errno));
        return -1;
    }
    unsigned char tail[16];
    if (fseek(file, -16L, SEEK_END) != 0 || fread(tail, 1, sizeof(tail), file) != sizeof(tail)) {
        fprintf(stderr, "wang: cannot read the AOT trailer from %s\n", self);
        fclose(file);
        return -1;
    }
    if (memcmp(tail + 8, "WANGHOST", 8) != 0) {
        fputs("wang: no appended plugin host trailer\n", stderr);
        fclose(file);
        return -1;
    }
    unsigned long long len = (unsigned long long)wang_host_le64(tail);
    if (len == 0 || len > 512ULL * 1024ULL * 1024ULL) {
        fprintf(stderr, "wang: invalid appended host length %llu\n", len);
        fclose(file);
        return -1;
    }
    if (fseek(file, -(long)(16 + len), SEEK_END) != 0) {
        fputs("wang: cannot seek to the appended plugin host\n", stderr);
        fclose(file);
        return -1;
    }
    *length = len;
    *source = file;
    return 0;
}

static int wang_host_copy(FILE *source, FILE *target, unsigned long long length) {
    unsigned char buffer[8192];
    unsigned long long left = length;
    while (left > 0) {
        size_t want = left < sizeof(buffer) ? (size_t)left : sizeof(buffer);
        size_t got = fread(buffer, 1, want, source);
        if (got != want || fwrite(buffer, 1, got, target) != got) {
            return -1;
        }
        left -= got;
    }
    return 0;
}

#if defined(_WIN32)
static int wang_host_extract(char *path, size_t cap) {
    unsigned long long length = 0;
    FILE *source = NULL;
    if (wang_host_open(&length, &source) != 0) {
        return -1;
    }
    char dir[MAX_PATH];
    DWORD used = GetTempPathA((DWORD)sizeof(dir), dir);
    if (used == 0 || used >= sizeof(dir) || GetTempFileNameA(dir, "wgh", 0, path) == 0) {
        fclose(source);
        return -1;
    }
    FILE *target = fopen(path, "wb");
    if (target == NULL) {
        fclose(source);
        DeleteFileA(path);
        return -1;
    }
    int failed = wang_host_copy(source, target, length) != 0;
    failed = fclose(target) != 0 || failed;
    fclose(source);
    if (failed) {
        DeleteFileA(path);
        return -1;
    }
    (void)cap;
    return 0;
}
#else
static int wang_host_extract(char *path, size_t cap) {
    unsigned long long length = 0;
    FILE *source = NULL;
    if (wang_host_open(&length, &source) != 0) {
        return -1;
    }
    const char *dir = getenv("TMPDIR");
    if (dir == NULL || *dir == '\0') {
        dir = "/tmp";
    }
#if defined(__APPLE__)
    const char *suffix = ".dylib";
#else
    const char *suffix = ".so";
#endif
    int fd = -1;
    for (unsigned int attempt = 0; attempt < 100; ++attempt) {
        int n = snprintf(
            path,
            cap,
            "%s/wang-host-%ld-%lu%s",
            dir,
            (long)getpid(),
            (unsigned long)time(NULL) + attempt,
            suffix);
        if (n < 0 || (size_t)n >= cap) {
            fputs("wang: plugin host path is too long\n", stderr);
            fclose(source);
            return -1;
        }
        fd = open(path, O_CREAT | O_EXCL | O_WRONLY, 0700);
        if (fd >= 0) {
            break;
        }
    }
    if (fd < 0) {
        fprintf(stderr, "wang: cannot create plugin host in %s: %s\n", dir, strerror(errno));
        fclose(source);
        return -1;
    }
    FILE *target = fdopen(fd, "wb");
    if (target == NULL) {
        fprintf(stderr, "wang: cannot open plugin host stream: %s\n", strerror(errno));
        close(fd);
        fclose(source);
        unlink(path);
        return -1;
    }
    int failed = wang_host_copy(source, target, length) != 0;
    failed = fclose(target) != 0 || failed;
    fclose(source);
    if (failed) {
        fprintf(stderr, "wang: cannot write plugin host %s: %s\n", path, strerror(errno));
        unlink(path);
        return -1;
    }
    return 0;
}
#endif
#endif

int wang_plugin_bootstrap(void) {
    const char *plugin = getenv("WANG_PLUGIN");
    if (plugin == NULL || *plugin == '\0') {
        return -1;
    }
    int once = getenv("WANG_PLUGIN_ONCE") != NULL;

#if defined(_WIN32)
#ifdef WANG_HOST_APPENDED
    char path[1024];
    if (wang_host_extract(path, sizeof(path)) != 0) {
        fputs("wang: cannot extract the appended plugin host\n", stderr);
        return 127;
    }
    HMODULE handle = LoadLibraryA(path);
    if (handle == NULL) {
        fprintf(stderr, "wang: cannot load the appended plugin host (error %lu)\n", (unsigned long)GetLastError());
        DeleteFileA(path);
        return 127;
    }
    (void)MoveFileExA(path, NULL, MOVEFILE_DELAY_UNTIL_REBOOT);
#else
    HMODULE handle = LoadLibraryA("wang_host.dll");
    if (handle == NULL) {
        fputs("wang: cannot load wang_host.dll next to the AOT binary\n", stderr);
        return 127;
    }
#endif
    WangAbiVersionFn version = (WangAbiVersionFn)(void *)GetProcAddress(handle, "wang_host_abi_version");
    if (version == NULL || version() != 1) {
        fputs("wang: wang_host.dll ABI mismatch\n", stderr);
        return 127;
    }
    WangRunFn run = (WangRunFn)(void *)GetProcAddress(handle, once ? "wang_host_run" : "wang_host_run_watch");
    if (run == NULL) {
        fputs("wang: wang_host.dll has no plugin entry point\n", stderr);
        return 127;
    }
    return run(plugin);
#else
#ifdef WANG_HOST_APPENDED
    char path[1024];
    if (wang_host_extract(path, sizeof(path)) != 0) {
        fputs("wang: cannot extract the appended plugin host\n", stderr);
        return 127;
    }
    void *handle = dlopen(path, RTLD_NOW | RTLD_LOCAL);
    if (handle == NULL) {
        fprintf(stderr, "wang: cannot load the appended plugin host: %s\n", dlerror());
        unlink(path);
        return 127;
    }
    unlink(path);
#else
#if defined(__APPLE__)
    const char *library = "libwang_host.dylib";
#else
    const char *library = "libwang_host.so";
#endif
    void *handle = dlopen(library, RTLD_NOW | RTLD_LOCAL);
    if (handle == NULL) {
        fputs("wang: cannot load libwang_host next to the AOT binary\n", stderr);
        return 127;
    }
#endif
    WangAbiVersionFn version = (WangAbiVersionFn)dlsym(handle, "wang_host_abi_version");
    if (version == NULL || version() != 1) {
        fputs("wang: libwang_host ABI mismatch\n", stderr);
        return 127;
    }
    WangRunFn run = (WangRunFn)dlsym(handle, once ? "wang_host_run" : "wang_host_run_watch");
    if (run == NULL) {
        fputs("wang: libwang_host has no plugin entry point\n", stderr);
        return 127;
    }
    return run(plugin);
#endif
}
#endif

/* ---- Native channels, tasks and cooperative cancellation -----------------
 * These are AOT primitives: handles are pointers widened to int64_t. The
 * generated code calls them directly; no VM or interpreter is involved.
 */
#if defined(_WIN32)
typedef volatile LONG WCancelFlag;
static int w_cancel_get(WCancelFlag *flag) { return InterlockedCompareExchange(flag, 0, 0) != 0; }
static int w_cancel_set(WCancelFlag *flag) { return InterlockedExchange(flag, 1) == 0; }
#else
typedef _Atomic(int) WCancelFlag;
static int w_cancel_get(WCancelFlag *flag) { return *flag != 0; }
static int w_cancel_set(WCancelFlag *flag) { return atomic_exchange(flag, 1) == 0; }
#endif

typedef struct WToken {
    WCancelFlag flag;
} WToken;

#if defined(_WIN32)
typedef CRITICAL_SECTION WMutex;
typedef CONDITION_VARIABLE WCond;
static void w_mutex_init(WMutex *m) { InitializeCriticalSection(m); }
static void w_mutex_lock(WMutex *m) { EnterCriticalSection(m); }
static void w_mutex_unlock(WMutex *m) { LeaveCriticalSection(m); }
static void w_cond_init(WCond *c) { InitializeConditionVariable(c); }
static void w_cond_wait(WCond *c, WMutex *m, int ms) {
    SleepConditionVariableCS(c, m, (DWORD)ms);
}
static void w_cond_broadcast(WCond *c) { WakeAllConditionVariable(c); }
#else
typedef pthread_mutex_t WMutex;
typedef pthread_cond_t WCond;
static void w_mutex_init(WMutex *m) { pthread_mutex_init(m, NULL); }
static void w_mutex_lock(WMutex *m) { pthread_mutex_lock(m); }
static void w_mutex_unlock(WMutex *m) { pthread_mutex_unlock(m); }
static void w_cond_init(WCond *c) { pthread_cond_init(c, NULL); }
static void w_cond_wait(WCond *c, WMutex *m, int ms) {
    struct timespec ts;
    clock_gettime(CLOCK_REALTIME, &ts);
    ts.tv_sec += ms / 1000;
    ts.tv_nsec += (long)(ms % 1000) * 1000000L;
    if (ts.tv_nsec >= 1000000000L) {
        ts.tv_sec += 1;
        ts.tv_nsec -= 1000000000L;
    }
    pthread_cond_timedwait(c, m, &ts);
}
static void w_cond_broadcast(WCond *c) { pthread_cond_broadcast(c); }
#endif

typedef struct WChannel {
    WMutex mu;
    WCond cv;
    int64_t *data;
    size_t cap;
    size_t len;
    size_t head;
    int closed;
} WChannel;

typedef struct WResume WResume;
typedef struct WTask {
    int detached;
    WMutex mu;
    WCond cv;
    WToken *token;
    int done; /* protected by mu */
    int cancelled; /* protected by mu */
    WCancelFlag requested;
    struct WTask *parent;
    size_t children; /* protected by mu */
    int body_finished;
    int child_cancelled;
    int fallible;
    int body_failed;
    int child_failed;
    int failed;
    void (*entry)(void *);
    void *ctx;

    WResume *waiters;
    WResume *ready_resume;
    struct WTask *registry_next;
} WTask;

typedef struct WPoolNode {
    WTask *task;
    struct WPoolNode *next;
} WPoolNode;

struct WResume {
    WTask *task;
    WResume *next;
    WResume **target_link;
    WResume *next_dormant;
    WResume **dormant_link;
    WPoolNode node; /* intrusive node is reusable after its prior step dequeues */
    int64_t (*entry)(void *, int64_t, int64_t);
    int64_t slots[WANG_RESUME_FRAME_SLOTS]; /* captures, spills, initialized mask, next PC */
    uint64_t targets;
    uint32_t sites;
    uint64_t edges;
    unsigned remaining;
    int64_t pc;
    int64_t result;
    int admitted;
};

typedef struct WPool {
    int64_t pending;
    WMutex mu;
    WCond cv;
    WPoolNode *head;
    WPoolNode *tail;
    int idle;
    int threads;
    int queued;
    int resumable;
    WResume *dormant;
    WTask *registry;
} WPool;

static WPool wang_pool;
#define WANG_MAX_RESUMABLE_TASKS 256
static void wang_pool_init(void);
static void wang_dispatch_resumes(WResume *ready);
static void wang_resume_discard(WResume *frame, int failure, WResume **ready);
static void wang_resume_discard_batch(WResume *discard);

#if defined(_WIN32)
__declspec(thread) static WTask *wang_current_task = NULL;
__declspec(thread) static int64_t wang_worker_id = 1;
__declspec(thread) static int wang_cancel_pending = 0;
#else
static _Thread_local WTask *wang_current_task = NULL;
static _Thread_local int64_t wang_worker_id = 1;
static _Thread_local int wang_cancel_pending = 0;
#endif

int64_t wang_thread_id(void) { return wang_worker_id; }

/* Full-hosted runtime is linked with pthreads/Win32 threads; this entry is
 * also used by single-thread Web/wasm hosts as a capability probe (returns 1). */
int64_t wang_available_parallelism(void) {
#if defined(_WIN32)
    SYSTEM_INFO si;
    GetSystemInfo(&si);
    return si.dwNumberOfProcessors > 0 ? (int64_t)si.dwNumberOfProcessors : 1;
#else
    long n = sysconf(_SC_NPROCESSORS_ONLN);
    return n > 0 ? (int64_t)n : 1;
#endif
}

static void wang_pool_grow_if_blocked(void);

static void wang_runtime_error(const char *message) {
    fprintf(stderr, "wang: runtime error: %s\n", message);
    fflush(stderr);
    abort();
}

double wang_bits_f64(int64_t bits) {
    double value;
    memcpy(&value, &bits, sizeof(value));
    return value;
}

int64_t wang_channel_create(int64_t capacity) {
    if (capacity < 1) capacity = 1;
    if (capacity > 1000000) capacity = 1000000;
    WChannel *ch = (WChannel *)calloc(1, sizeof(WChannel));
    if (ch == NULL) wang_runtime_error("out of memory creating channel");
    ch->cap = (size_t)capacity;
    ch->data = (int64_t *)calloc(ch->cap, sizeof(int64_t));
    if (ch->data == NULL) wang_runtime_error("out of memory creating channel buffer");
    w_mutex_init(&ch->mu);
    w_cond_init(&ch->cv);
    return (int64_t)(intptr_t)ch;
}

static WChannel *wang_channel(int64_t handle) {
    if (handle == 0) wang_runtime_error("invalid channel handle");
    return (WChannel *)(intptr_t)handle;
}

static int wang_task_cancel_requested(WTask *task) {
    for (; task != NULL; task = task->parent) {
        if (w_cancel_get(&task->requested) || (task->token != NULL && w_cancel_get(&task->token->flag))) return 1;
    }
    return 0;
}

/* Both lists are owned by the pool gate. Callbacks/Arc drops happen after all
 * task and pool locks are released, even for token-driven descendant wakes. */
static void wang_resume_unindex(WResume *frame) {
    *frame->dormant_link = frame->next_dormant;
    if (frame->next_dormant != NULL) frame->next_dormant->dormant_link = frame->dormant_link;
    frame->dormant_link = NULL;
    frame->target_link = NULL;
}

static WResume *wang_resume_collect_cancelled(void) {
    WResume *discard = NULL;
    for (WResume *frame = wang_pool.dormant; frame != NULL;) {
        WResume *next = frame->next_dormant;
        if (wang_task_cancel_requested(frame->task)) {
            *frame->target_link = frame->next;
            if (frame->next != NULL) frame->next->target_link = frame->target_link;
            wang_resume_unindex(frame);
            frame->next = discard;
            discard = frame;
        }
        frame = next;
    }
    return discard;
}

int64_t wang_cancel_check(void) {
    if (!wang_task_cancel_requested(wang_current_task)) return 0;
    wang_cancel_pending = 1;
    return 1;
}

int64_t wang_channel_send(int64_t handle, int64_t value) {
    WChannel *ch = wang_channel(handle);
    w_mutex_lock(&ch->mu);
    while (ch->len >= ch->cap) {
        if (ch->closed) {
            w_mutex_unlock(&ch->mu);
            wang_runtime_error("send on closed channel");
        }
        if (wang_cancel_check()) {
            w_mutex_unlock(&ch->mu);
            return 0;
        }
        wang_pool_grow_if_blocked();
        w_cond_wait(&ch->cv, &ch->mu, 5);
    }
    if (ch->closed) {
        w_mutex_unlock(&ch->mu);
        wang_runtime_error("send on closed channel");
    }
    size_t tail = (ch->head + ch->len) % ch->cap;
    ch->data[tail] = value;
    ch->len += 1;
    w_cond_broadcast(&ch->cv);
    w_mutex_unlock(&ch->mu);
    return 1;
}

int64_t wang_channel_try_send(int64_t handle, int64_t value) {
    WChannel *ch = wang_channel(handle);
    w_mutex_lock(&ch->mu);
    if (ch->closed || ch->len >= ch->cap) {
        w_mutex_unlock(&ch->mu);
        return 0;
    }
    size_t tail = (ch->head + ch->len) % ch->cap;
    ch->data[tail] = value;
    ch->len += 1;
    w_cond_broadcast(&ch->cv);
    w_mutex_unlock(&ch->mu);
    return 1;
}

int64_t wang_channel_receive(int64_t handle) {
    WChannel *ch = wang_channel(handle);
    w_mutex_lock(&ch->mu);
    while (ch->len == 0) {
        if (ch->closed) {
            w_mutex_unlock(&ch->mu);
            wang_runtime_error("receive from closed channel");
        }
        if (wang_cancel_check()) {
            w_mutex_unlock(&ch->mu);
            return 0;
        }
        wang_pool_grow_if_blocked();
        w_cond_wait(&ch->cv, &ch->mu, 5);
    }
    int64_t value = ch->data[ch->head];
    ch->head = (ch->head + 1) % ch->cap;
    ch->len -= 1;
    w_cond_broadcast(&ch->cv);
    w_mutex_unlock(&ch->mu);
    return value;
}

int64_t wang_channel_try_receive(int64_t handle) {
    WChannel *ch = wang_channel(handle);
    w_mutex_lock(&ch->mu);
    if (ch->len == 0) {
        w_mutex_unlock(&ch->mu);
        return 0;
    }
    int64_t value = ch->data[ch->head];
    ch->head = (ch->head + 1) % ch->cap;
    ch->len -= 1;
    w_cond_broadcast(&ch->cv);
    w_mutex_unlock(&ch->mu);
    return value;
}

int64_t wang_channel_receive_or(int64_t handle, int64_t fallback) {
    WChannel *ch = wang_channel(handle);
    w_mutex_lock(&ch->mu);
    if (ch->len == 0) {
        w_mutex_unlock(&ch->mu);
        return fallback;
    }
    int64_t value = ch->data[ch->head];
    ch->head = (ch->head + 1) % ch->cap;
    ch->len -= 1;
    w_cond_broadcast(&ch->cv);
    w_mutex_unlock(&ch->mu);
    return value;
}

int64_t wang_channel_close(int64_t handle) {
    WChannel *ch = wang_channel(handle);
    w_mutex_lock(&ch->mu);
    ch->closed = 1;
    w_cond_broadcast(&ch->cv);
    w_mutex_unlock(&ch->mu);
    return 1;
}

int64_t wang_channel_closed(int64_t handle) {
    WChannel *ch = wang_channel(handle);
    w_mutex_lock(&ch->mu);
    int closed = ch->closed;
    w_mutex_unlock(&ch->mu);
    return closed ? 1 : 0;
}

int64_t wang_channel_len(int64_t handle) {
    WChannel *ch = wang_channel(handle);
    w_mutex_lock(&ch->mu);
    int64_t len = (int64_t)ch->len;
    w_mutex_unlock(&ch->mu);
    return len;
}

int64_t wang_channel_capacity(int64_t handle) {
    WChannel *ch = wang_channel(handle);
    return (int64_t)ch->cap;
}

int64_t wang_token_new(void) {
    WToken *token = (WToken *)calloc(1, sizeof(WToken));
    if (token == NULL) wang_runtime_error("out of memory creating cancellation token");
    return (int64_t)(intptr_t)token;
}

static WToken *wang_token(int64_t handle) {
    if (handle == 0) wang_runtime_error("invalid cancellation token");
    return (WToken *)(intptr_t)handle;
}

int64_t wang_token_cancel(int64_t handle) {
    WToken *token = wang_token(handle);
    int accepted = w_cancel_set(&token->flag);
    if (accepted) {
        wang_pool_init();
        w_mutex_lock(&wang_pool.mu);
        WResume *discard = wang_resume_collect_cancelled();
        w_mutex_unlock(&wang_pool.mu);
        wang_resume_discard_batch(discard);
    }
    return accepted;
}

int64_t wang_token_cancelled(int64_t handle) {
    return w_cancel_get(&wang_token(handle)->flag);
}

int64_t wang_token_check(int64_t handle) {
    if (w_cancel_get(&wang_token(handle)->flag)) return wang_cancel_check();
    return 0;
}

static void wang_task_finish(WTask *task, WResume **ready) {
    int body = 1;
    int child_cancelled = 0;
    int child_failed = 0;
    while (task != NULL) {
        w_mutex_lock(&task->mu);
        if (body) {
            task->body_finished = 1;
        } else {
            task->children--;
            task->child_cancelled |= child_cancelled;
            task->child_failed |= child_failed;
        }
        if (!task->body_finished || task->children != 0) {
            w_mutex_unlock(&task->mu);
            return;
        }
        task->failed = task->body_failed || task->child_failed;
        task->cancelled = !task->failed && (task->child_cancelled || wang_task_cancel_requested(task));
        /* Lock order is task mutex then pool mutex, also used by Join, Cancel
         * and registration; a dispatched worker never runs under either. */
        w_mutex_lock(&wang_pool.mu);
        WResume *waiter = task->waiters;
        task->waiters = NULL;
        while (waiter != NULL) {
            WResume *next = waiter->next;
            wang_resume_unindex(waiter);
            waiter->result = !task->cancelled && !task->failed;
            waiter->next = *ready;
            *ready = waiter;
            waiter = next;
        }
        w_mutex_unlock(&wang_pool.mu);
        task->done = 1;
        child_cancelled = task->cancelled;
        child_failed = task->failed;
        w_cond_broadcast(&task->cv);
        w_mutex_unlock(&task->mu);
        task = task->parent;
        body = 0;
    }
}

/* Caller holds target mutex then pool gate. The old queue/park link has
 * already been claimed, so the same frame and lifetime ticket can re-arm. */
static WTask *wang_resume_target(WResume *frame, int64_t pc) {
    return (WTask *)(intptr_t)frame->slots[wang_resume_selected_slot(frame->targets, (unsigned)pc, frame->remaining)];
}

static void wang_resume_arm(WResume *frame, WResume **ready) {
    WTask *target = wang_resume_target(frame, frame->pc);
    int cycle = 0;
    for (WTask *scope = frame->task; scope != NULL; scope = scope->parent) {
        if (scope == target) { cycle = 1; break; }
    }
    if (cycle || target->done || wang_task_cancel_requested(frame->task)) {
        frame->result = !cycle && target->done && !target->cancelled && !target->failed;
        frame->next = *ready;
        *ready = frame;
    } else {
        frame->next = target->waiters;
        frame->target_link = &target->waiters;
        if (frame->next != NULL) frame->next->target_link = &frame->next;
        target->waiters = frame;
        frame->next_dormant = wang_pool.dormant;
        frame->dormant_link = &wang_pool.dormant;
        if (frame->next_dormant != NULL) frame->next_dormant->dormant_link = &frame->next_dormant;
        wang_pool.dormant = frame;
    }
}

/* Returns true for continuations whose single pending ticket is managed by
 * their final cleanup path, not the pool's per-ordinary-job epilogue. */
static int wang_task_run(WTask *task) {
    wang_current_task = task;
    wang_cancel_pending = 0;
    WResume *frame = task->ready_resume;
    task->ready_resume = NULL;
    int64_t action = 0;
    if (frame != NULL) {
        action = frame->entry(frame->slots, frame->pc, frame->result);
    } else {
        task->entry(task->ctx);
    }
    if (wang_cancel_pending) w_cancel_set(&task->requested);
    wang_current_task = NULL;
    wang_cancel_pending = 0;
    WResume *ready = NULL;
    if (frame != NULL) {
        int can_park = wang_resume_can_park(frame->edges, frame->sites, frame->pc, action, &frame->remaining);
        int suspended = 0;
        if (can_park) {
            WTask *target = wang_resume_target(frame, action);
            w_mutex_lock(&target->mu);
            w_mutex_lock(&wang_pool.mu);
            suspended = !wang_task_cancel_requested(task) && !task->body_failed;
            if (suspended) {
                frame->pc = action;
                wang_resume_arm(frame, &ready);
            }
            w_mutex_unlock(&wang_pool.mu);
            w_mutex_unlock(&target->mu);
        }
        if (!suspended) wang_resume_discard(frame, action != 0 && !can_park, &ready);
        wang_dispatch_resumes(ready);
        return 1;
    }
    wang_task_finish(task, &ready);
    wang_dispatch_resumes(ready);
    return 0;
}

#if defined(_WIN32)
static INIT_ONCE wang_pool_once = INIT_ONCE_STATIC_INIT;
static BOOL CALLBACK wang_pool_init_cb(PINIT_ONCE once, PVOID param, PVOID *context) {
    (void)once;
    (void)param;
    (void)context;
    w_mutex_init(&wang_pool.mu);
    w_cond_init(&wang_pool.cv);
    return TRUE;
}
static void wang_pool_init(void) {
    InitOnceExecuteOnce(&wang_pool_once, wang_pool_init_cb, NULL, NULL);
}
#else
static pthread_once_t wang_pool_once = PTHREAD_ONCE_INIT;
static void wang_pool_init_cb(void) {
    w_mutex_init(&wang_pool.mu);
    w_cond_init(&wang_pool.cv);
}
static void wang_pool_init(void) {
    pthread_once(&wang_pool_once, wang_pool_init_cb);
}
#endif

#if defined(_WIN32)
static DWORD WINAPI wang_pool_worker(LPVOID raw);
#else
static void *wang_pool_worker(void *raw);
#endif

void wang_task_drain(void) {
    wang_pool_init();
    w_mutex_lock(&wang_pool.mu);
    while (wang_pool.pending != 0)
        w_cond_wait(&wang_pool.cv, &wang_pool.mu, 1000);
    w_mutex_unlock(&wang_pool.mu);
}

static void wang_pool_run(WPoolNode *node) {
    WTask *task = node->task;
    if (task->ready_resume == NULL) free(node);
    if (wang_task_run(task)) return;
    if (task->detached) {
#if defined(_WIN32)
        DeleteCriticalSection(&task->mu);
#else
        pthread_cond_destroy(&task->cv);
        pthread_mutex_destroy(&task->mu);
#endif
        free(task->ctx);
        free(task->token);
        free(task);
    }
    w_mutex_lock(&wang_pool.mu);
    if (--wang_pool.pending == 0) w_cond_broadcast(&wang_pool.cv);
    w_mutex_unlock(&wang_pool.mu);
}

static void wang_pool_spawn_worker_locked(void) {
    if (wang_pool.threads >= 1024) return;
    wang_pool.threads += 1;
    void *id = (void *)(uintptr_t)(wang_pool.threads + 1);
#if defined(_WIN32)
    HANDLE thread = CreateThread(NULL, 0, wang_pool_worker, id, 0, NULL);
    if (thread == NULL) {
        wang_pool.threads -= 1;
        return;
    }
    CloseHandle(thread);
#else
    pthread_t thread;
    if (pthread_create(&thread, NULL, wang_pool_worker, id) != 0) {
        wang_pool.threads -= 1;
        return;
    }
    pthread_detach(thread);
#endif
}

#if defined(_WIN32)
static DWORD WINAPI wang_pool_worker(LPVOID raw) {
    wang_worker_id = (int64_t)(uintptr_t)raw;
    for (;;) {
        w_mutex_lock(&wang_pool.mu);
        while (wang_pool.head == NULL) {
            wang_pool.idle += 1;
            w_cond_wait(&wang_pool.cv, &wang_pool.mu, 1000);
            wang_pool.idle -= 1;
        }
        WPoolNode *node = wang_pool.head;
        wang_pool.head = node->next;
        if (wang_pool.head == NULL) wang_pool.tail = NULL;
        wang_pool.queued -= 1;
        w_mutex_unlock(&wang_pool.mu);
        wang_pool_run(node);
    }
    return 0;
}
#else
static void *wang_pool_worker(void *raw) {
    wang_worker_id = (int64_t)(uintptr_t)raw;
    for (;;) {
        w_mutex_lock(&wang_pool.mu);
        while (wang_pool.head == NULL) {
            wang_pool.idle += 1;
            w_cond_wait(&wang_pool.cv, &wang_pool.mu, 1000);
            wang_pool.idle -= 1;
        }
        WPoolNode *node = wang_pool.head;
        wang_pool.head = node->next;
        if (wang_pool.head == NULL) wang_pool.tail = NULL;
        wang_pool.queued -= 1;
        w_mutex_unlock(&wang_pool.mu);
        wang_pool_run(node);
    }
    return NULL;
}
#endif

/* This QUEUE lock protects the lifetime ticket and ready FIFO, not the
 * task's cancellation/terminal state. Dormant frames do not touch the FIFO. */
static void wang_resume_discard(WResume *frame, int failure, WResume **ready) {
    WTask *task = frame->task;
    int admitted = frame->admitted;
    frame->entry(frame->slots, frame->pc, 2);
    free(frame);
    if (admitted) {
        w_mutex_lock(&wang_pool.mu);
        --wang_pool.resumable;
        w_mutex_unlock(&wang_pool.mu);
    }
    w_mutex_lock(&task->mu);
    task->body_failed |= failure;
    w_mutex_unlock(&task->mu);
    wang_task_finish(task, ready);
    if (admitted) {
        w_mutex_lock(&wang_pool.mu);
        if (--wang_pool.pending == 0) w_cond_broadcast(&wang_pool.cv);
        w_mutex_unlock(&wang_pool.mu);
    }
}

static void wang_resume_discard_batch(WResume *discard) {
    WResume *ready = NULL;
    while (discard != NULL) {
        WResume *next = discard->next;
        wang_resume_discard(discard, 0, &ready);
        discard = next;
    }
    wang_dispatch_resumes(ready);
}

static void wang_dispatch_resumes(WResume *ready) {
    while (ready != NULL) {
        WResume *frame = ready;
        ready = frame->next;
        WTask *task = frame->task;
        w_mutex_lock(&task->mu);
        int cancelled = wang_task_cancel_requested(task);
        int queued = 0;
        if (!cancelled) {
            w_mutex_lock(&wang_pool.mu);
            if (wang_pool.idle == 0 && wang_pool.threads < 32) wang_pool_spawn_worker_locked();
            if (wang_pool.threads > 0) {
                task->ready_resume = frame;
                WPoolNode *node = &frame->node;
                node->next = NULL;
                if (wang_pool.tail == NULL) {
                    wang_pool.head = node;
                } else {
                    wang_pool.tail->next = node;
                }
                wang_pool.tail = node;
                wang_pool.queued += 1;
                queued = 1;
                w_cond_broadcast(&wang_pool.cv);
            }
            w_mutex_unlock(&wang_pool.mu);
        }
        w_mutex_unlock(&task->mu);
        if (!queued) wang_resume_discard(frame, !cancelled, &ready);
    }
}

static void wang_pool_submit(WTask *task) {
    wang_pool_init();
    WPoolNode *node = (WPoolNode *)calloc(1, sizeof(WPoolNode));
    if (node == NULL) wang_runtime_error("out of memory queueing task");
    node->task = task;
    w_mutex_lock(&wang_pool.mu);
    if (!task->detached) {
        task->registry_next = wang_pool.registry;
        wang_pool.registry = task;
    }
    if (wang_pool.tail == NULL) {
        wang_pool.head = node;
    } else {
        wang_pool.tail->next = node;
    }
    wang_pool.tail = node;
    wang_pool.queued += 1;
    ++wang_pool.pending;
    if (wang_pool.idle == 0 && wang_pool.threads < 32) {
        wang_pool_spawn_worker_locked();
    } else {
        w_cond_broadcast(&wang_pool.cv);
    }
    w_mutex_unlock(&wang_pool.mu);
}

static void wang_pool_grow_if_blocked(void) {
    wang_pool_init();
    w_mutex_lock(&wang_pool.mu);
    if (wang_pool.idle == 0 && wang_pool.queued > 0) {
        wang_pool_spawn_worker_locked();
    }
    w_mutex_unlock(&wang_pool.mu);
}

int64_t wang_task_ctx_new(int64_t n, int64_t a0, int64_t a1, int64_t a2, int64_t a3) {
    int64_t *ctx = (int64_t *)calloc(5, sizeof(int64_t));
    if (ctx == NULL) wang_runtime_error("out of memory creating task arguments");
    ctx[0] = n;
    ctx[1] = a0;
    ctx[2] = a1;
    ctx[3] = a2;
    ctx[4] = a3;
    return (int64_t)(intptr_t)ctx;
}

static int64_t wang_submit_task(int64_t entry, int64_t ctx, int64_t token_handle, int detached, int scoped) {
    WTask *task = (WTask *)calloc(1, sizeof(WTask));
    if (task == NULL) wang_runtime_error("out of memory creating task");
    w_mutex_init(&task->mu);
    w_cond_init(&task->cv);
    task->token = token_handle == 0 ? NULL : wang_token(token_handle);
    task->entry = (void (*)(void *))(intptr_t)entry;
    task->ctx = (void *)(intptr_t)ctx;
    task->detached = detached;
    task->fallible = scoped == 2;
    if (scoped && wang_current_task != NULL && !wang_current_task->detached) {
        task->parent = wang_current_task;
        w_mutex_lock(&task->parent->mu);
        task->parent->children++;
        w_mutex_unlock(&task->parent->mu);
    }
    wang_pool_submit(task);
    return detached ? 1 : (int64_t)(intptr_t)task;
}

int64_t wang_task_spawn(int64_t entry, int64_t ctx, int64_t token_handle) {
    return wang_submit_task(entry, ctx, token_handle, 0, 0);
}

int64_t wang_task_spawn_scoped(int64_t entry, int64_t ctx, int64_t token_handle) {
    return wang_submit_task(entry, ctx, token_handle, 0, 1);
}

int64_t wang_task_spawn_fallible(int64_t entry, int64_t ctx, int64_t token_handle) {
    return wang_submit_task(entry, ctx, token_handle, 0, 2);
}

int64_t wang_task_spawn_detached(int64_t entry, int64_t ctx) {
    return wang_submit_task(entry, ctx, 0, 1, 0);
}

static WTask *wang_task(int64_t handle) {
    if (handle == 0) wang_runtime_error("invalid task handle");
    return (WTask *)(intptr_t)handle;
}

int64_t wang_task_spawn_resumable(int64_t entry, int64_t sites, int64_t targets, int64_t edges,
                                  int64_t a0, int64_t a1, int64_t a2, int64_t a3) {
    if (!wang_resume_valid_plan(sites, (uint64_t)targets, (uint64_t)edges)
        || !wang_resume_distinct((uint64_t)targets, a0, a1, a2, a3)) return 0;
    int64_t captures[WANG_RESUME_CAPTURES] = {a0, a1, a2, a3};
    wang_pool_init();
    w_mutex_lock(&wang_pool.mu);
    unsigned mask = WANG_RESUME_TASK_MASK((uint32_t)targets);
    for (unsigned slot = 0; slot < WANG_RESUME_CAPTURES; ++slot) {
        if (!(mask & (1u << slot))) continue;
        WTask *target = wang_pool.registry;
        while (target != NULL && target != (WTask *)(intptr_t)captures[slot]) target = target->registry_next;
        if (target == NULL) {
            w_mutex_unlock(&wang_pool.mu);
            return 0; /* no ownership transferred */
        }
    }
    w_mutex_unlock(&wang_pool.mu);
    WTask *task = (WTask *)calloc(1, sizeof(WTask));
    WResume *frame = (WResume *)calloc(1, sizeof(WResume));
    if (task == NULL || frame == NULL) {
        free(task);
        free(frame);
        return 0;
    }
    w_mutex_init(&task->mu);
    w_cond_init(&task->cv);
    task->fallible = 1;
    frame->task = task;
    frame->sites = (uint32_t)sites;
    frame->targets = (uint64_t)targets;
    frame->edges = (uint64_t)edges;
    unsigned trips = (unsigned)WANG_RESUME_TRIPS((uint32_t)targets);
    frame->remaining = trips == 0 ? 0 : trips - 1;
    frame->pc = 1;
    frame->entry = (int64_t (*)(void *, int64_t, int64_t))(intptr_t)entry;
    frame->slots[0] = a0;
    frame->slots[1] = a1;
    frame->slots[2] = a2;
    frame->slots[3] = a3;
    frame->node.task = task;

    WTask *parent = wang_current_task;
    if (parent != NULL && !parent->detached) {
        task->parent = parent;
        w_mutex_lock(&parent->mu);
        ++parent->children;
        w_mutex_unlock(&parent->mu);
    }
    WTask *target = wang_resume_target(frame, frame->pc);
    w_mutex_lock(&target->mu);
    w_mutex_lock(&wang_pool.mu);
    task->registry_next = wang_pool.registry;
    wang_pool.registry = task;
    if (wang_pool.resumable >= WANG_MAX_RESUMABLE_TASKS) {
        w_mutex_unlock(&wang_pool.mu);
        w_mutex_unlock(&target->mu);
        WResume *ready = NULL;
        wang_resume_discard(frame, 1, &ready);
        wang_dispatch_resumes(ready);
        return (int64_t)(intptr_t)task;
    }
    frame->admitted = 1;
    ++wang_pool.resumable;
    ++wang_pool.pending;
    WResume *ready = NULL;
    wang_resume_arm(frame, &ready);
    w_mutex_unlock(&wang_pool.mu);
    w_mutex_unlock(&target->mu);
    wang_dispatch_resumes(ready);
    return (int64_t)(intptr_t)task;
}

int64_t wang_task_cancel(int64_t handle) {
    WTask *task = wang_task(handle);
    w_mutex_lock(&task->mu);
    int accepted = !task->done && !wang_task_cancel_requested(task);
    WResume *discard = NULL;
    if (accepted) {
        w_cancel_set(&task->requested);
        w_mutex_lock(&wang_pool.mu);
        discard = wang_resume_collect_cancelled();
        w_mutex_unlock(&wang_pool.mu);
    }
    w_mutex_unlock(&task->mu);
    wang_resume_discard_batch(discard);
    return accepted;
}

int64_t wang_task_join(int64_t handle) {
    WTask *task = wang_task(handle);
    for (WTask *caller = wang_current_task; caller != NULL; caller = caller->parent) {
        if (caller == task) return 0;
    }
    w_mutex_lock(&task->mu);
    while (!task->done) {
        if (wang_cancel_check()) {
            w_mutex_unlock(&task->mu);
            return 0;
        }
        wang_pool_grow_if_blocked();
        w_cond_wait(&task->cv, &task->mu, 5);
    }
    int ok = !task->cancelled && !task->failed;
    w_mutex_unlock(&task->mu);
    return ok ? 1 : 0;
}

int64_t wang_task_done(int64_t handle) {
    WTask *task = wang_task(handle);
    w_mutex_lock(&task->mu);
    int done = task->done;
    w_mutex_unlock(&task->mu);
    return done ? 1 : 0;
}

int64_t wang_task_completed(int64_t handle) {
    WTask *task = wang_task(handle);
    w_mutex_lock(&task->mu);
    int done = task->done && !task->cancelled && !task->failed;
    w_mutex_unlock(&task->mu);
    return done ? 1 : 0;
}

int64_t wang_task_cancelled(int64_t handle) {
    WTask *task = wang_task(handle);
    w_mutex_lock(&task->mu);
    int cancelled = task->done ? task->cancelled : wang_task_cancel_requested(task);
    w_mutex_unlock(&task->mu);
    return cancelled;
}

int64_t wang_task_failed(int64_t handle) {
    WTask *task = wang_task(handle);
    w_mutex_lock(&task->mu);
    int failed = task->done && task->failed;
    w_mutex_unlock(&task->mu);
    return failed;
}

int64_t wang_task_failure_pending(void) {
    WTask *task = wang_current_task;
    if (task == NULL) return 0;
    w_mutex_lock(&task->mu);
    int failed = task->body_failed;
    w_mutex_unlock(&task->mu);
    return failed;
}

int64_t wang_task_record_panic(const char *ptr, int64_t len) {
    WTask *task = wang_current_task;
    if (task == NULL || !task->fallible) return 0;
    w_mutex_lock(&task->mu);
    int first = !task->body_failed;
    task->body_failed = 1;
    w_mutex_unlock(&task->mu);
    if (first) {
        fputs("wang: task panic: ", stderr);
        if (len != 0) fwrite(ptr, 1, (size_t)len, stderr);
        fputc('\n', stderr);
        fflush(stderr);
    }
    return 1;
}

void wang_sleep_ms(int64_t ms) {
    while (ms > 0) {
        if (wang_cancel_check()) return;
        int64_t step = ms > 10 ? 10 : ms;
#if defined(_WIN32)
        Sleep((DWORD)step);
#else
        usleep((useconds_t)(step * 1000));
#endif
        ms -= step;
    }
}

int64_t wang_now_ms(void) {
#if defined(_WIN32)
    FILETIME ft;
    GetSystemTimeAsFileTime(&ft);
    ULARGE_INTEGER value;
    value.LowPart = ft.dwLowDateTime;
    value.HighPart = ft.dwHighDateTime;
    return (int64_t)(value.QuadPart / 10000ULL - 11644473600000ULL);
#else
    struct timespec ts;
    clock_gettime(CLOCK_REALTIME, &ts);
    return (int64_t)ts.tv_sec * 1000 + ts.tv_nsec / 1000000;
#endif
}

/* Process-local monotonic microseconds from the first read, matching the
 * interpreter's Host::monotonic_elapsed contract for hosted AOT programs. */
int64_t wang_now_us(void) {
#if defined(_WIN32)
    LARGE_INTEGER now, frequency;
    static volatile LONG64 origin = -1;
    if (!QueryPerformanceFrequency(&frequency) || frequency.QuadPart <= 0 ||
        !QueryPerformanceCounter(&now) || now.QuadPart < 0) {
        return 0;
    }
    int64_t at = (int64_t)now.QuadPart;
    LONG64 previous = InterlockedCompareExchange64(&origin, (LONG64)at, (LONG64)-1);
    int64_t base = previous == -1 ? at : (int64_t)previous;
    if (at < base) {
        if (!QueryPerformanceCounter(&now) || now.QuadPart < base) return 0;
        at = (int64_t)now.QuadPart;
    }
    uint64_t delta = (uint64_t)(at - base);
    uint64_t ticks = (uint64_t)frequency.QuadPart;
    return (int64_t)((delta / ticks) * 1000000ULL + (delta % ticks) * 1000000ULL / ticks);
#else
    struct timespec ts;
    if (clock_gettime(CLOCK_MONOTONIC, &ts) != 0) return 0;
    int64_t now = (int64_t)ts.tv_sec * 1000000LL + (int64_t)ts.tv_nsec / 1000LL;
    static _Atomic int64_t origin = -1;
    int64_t expected = -1;
    if (atomic_compare_exchange_strong(&origin, &expected, now)) {
        return 0;
    }
    return now > expected ? now - expected : 0;
#endif
}
#endif /* !defined(WANG_FREESTANDING) */

/* Private native-test hooks, shared by hosted and freestanding images.
 * Only the synchronous case stack takes this exit; worker delivery remains
 * the scheduler's responsibility. Ordinary program code never polls it. */
void wang_test_begin(void) {
    wang_test_msg[0] = '\0';
    wang_test_failed = 0;
    wang_test_active = 1;
}

int wang_test_failure_pending(void) {
    if (!wang_test_failed || !wang_test_active) return 0;
#if defined(WANG_FREESTANDING)
    return fs_cur_task() == 0;
#else
    return wang_current_task == NULL;
#endif
}



