/* Hosted synchronization. All state transitions are serialized by the
 * monitor, including atomic fetch/CAS, waiter registration and withdrawal.
 * pthread_cond_wait releases it while a task is asleep. */
enum PKind { P_MUTEX, P_RW, P_SEM, P_COND, P_ONCE, P_WG, P_BARRIER, P_I64, P_BOOL };
typedef struct PWaiter {
    int notified;
    struct PWaiter *next;
} PWaiter;
typedef struct {
    enum PKind kind;
    pthread_cond_t changed;
    int64_t value;
    uint64_t round;
    int64_t parties;
    int writers;
    pthread_t owner;
    PWaiter *waiters;
} PSync;

static pthread_mutex_t p_monitor = PTHREAD_MUTEX_INITIALIZER;
static PSync **p_handles;
static size_t p_count, p_capacity;

static int64_t p_new(enum PKind kind, int64_t value) {
    if (p_count == p_capacity) {
        size_t cap = p_capacity ? p_capacity * 2 : 64;
        if (cap < p_capacity || cap > SIZE_MAX / sizeof(PSync *)) return 0;
        PSync **next = realloc(p_handles, cap * sizeof(*next));
        if (!next) return 0;
        p_handles = next;
        p_capacity = cap;
    }
    PSync *s = calloc(1, sizeof(*s));
    if (!s) return 0;
    pthread_condattr_t attr;
    if (pthread_condattr_init(&attr)) { free(s); return 0; }
    int error = 0;
#if !defined(__APPLE__)
    error = pthread_condattr_setclock(&attr, CLOCK_MONOTONIC);
#endif
    if (!error) error = pthread_cond_init(&s->changed, &attr);
    pthread_condattr_destroy(&attr);
    if (error) { free(s); return 0; }
    s->kind = kind;
    if (kind == P_BARRIER) s->parties = value > 0 ? value : 1;
    else s->value = value;
    p_handles[p_count++] = s;
    return (int64_t)p_count;
}

static PSync *p_find(int64_t id, enum PKind kind) {
    if (id < 1 || (uint64_t)id > p_count) return NULL;
    PSync *s = p_handles[id - 1];
    return s->kind == kind ? s : NULL;
}

static struct timespec p_deadline(int64_t ms) {
    struct timespec at;
    clock_gettime(CLOCK_MONOTONIC, &at);
    if (ms > 0) {
        at.tv_sec += ms / 1000;
        at.tv_nsec += (ms % 1000) * 1000000L;
        if (at.tv_nsec >= 1000000000L) { at.tv_sec++; at.tv_nsec -= 1000000000L; }
    }
    return at;
}

static int p_wait(PSync *s, const struct timespec *end) {
#if defined(__APPLE__)
    struct timespec now, left;
    clock_gettime(CLOCK_MONOTONIC, &now);
    left.tv_sec = end->tv_sec - now.tv_sec;
    left.tv_nsec = end->tv_nsec - now.tv_nsec;
    if (left.tv_nsec < 0) { left.tv_sec--; left.tv_nsec += 1000000000L; }
    if (left.tv_sec < 0) return 0;
    return pthread_cond_timedwait_relative_np(&s->changed, &p_monitor, &left) == 0;
#else
    return pthread_cond_timedwait(&s->changed, &p_monitor, end) == 0;
#endif
}

/* Caller owns the monitor. Registration and release happen before the
 * atomic sleep, so neither a signal nor a timeout can lose the mutex. */
static int p_cond_wait(PSync *cv, PSync *mutex, int64_t ms) {
    struct timespec end = p_deadline(ms);
    PWaiter waiter = {0, cv->waiters};
    cv->waiters = &waiter;
    mutex->value = 0;
    pthread_cond_signal(&mutex->changed);
    while (!waiter.notified && ms > 0 && p_wait(cv, &end)) {}
    PWaiter **link = &cv->waiters;
    while (*link != &waiter) link = &(*link)->next;
    *link = waiter.next;
    while (mutex->value) pthread_cond_wait(&mutex->changed, &p_monitor);
    mutex->value = 1;
    mutex->owner = pthread_self();
    return waiter.notified;
}

static int p_ready(PSync *s, int64_t op) {
    if (op == 104) return s->value >= 0 && !s->writers;
    if (op == 109) return s->value > 0;
    return s->value == 0;
}

static int p_acquire(PSync *s, int64_t op, int64_t ms) {
    if (op == 105) s->writers++;
    if (!p_ready(s, op) && ms > 0) {
        struct timespec end = p_deadline(ms);
        while (!p_ready(s, op) && p_wait(s, &end)) {}
    }
    if (op == 105) {
        s->writers--;
        if (!s->writers) pthread_cond_broadcast(&s->changed);
    }
    if (!p_ready(s, op)) return 0;
    switch (op) {
        case 101: s->value = 1; s->owner = pthread_self(); break;
        case 104: s->value++; break;
        case 105: s->value = -1; s->owner = pthread_self(); break;
        case 109: s->value--; break;
        case 121: break; /* WaitGroup never consumes a permit */
    }
    return 1;
}

static int64_t p_barrier(PSync *s, int64_t ms) {
    uint64_t round = s->round;
    if (++s->value == s->parties) {
        s->round++;
        s->value = 0;
        pthread_cond_broadcast(&s->changed);
        return 0;
    }
    struct timespec end = p_deadline(ms);
    while (s->round == round && ms > 0 && p_wait(s, &end)) {}
    if (s->round != round) return 0;
    s->value--;
    return -1;
}

slot_t wang_posix_sync(int64_t op, slot_t a, slot_t b, slot_t c) {
    static const enum PKind kinds[] = {
        P_MUTEX, P_MUTEX, P_MUTEX,
        P_RW, P_RW, P_RW, P_RW, P_RW,
        P_SEM, P_SEM, P_SEM,
        P_COND, P_COND, P_COND, P_COND,
        P_ONCE, P_ONCE, P_ONCE,
        P_WG, P_WG, P_WG, P_WG,
        P_BARRIER, P_BARRIER,
        P_I64, P_I64, P_I64, P_I64, P_I64, P_I64,
        P_BOOL, P_BOOL, P_BOOL, P_BOOL
    };
    if (op < 100 || op > 133) return t_sys_err("InvalidState", "unknown sync operation", "");
    enum PKind kind = kinds[op - 100];
    pthread_mutex_lock(&p_monitor);
    slot_t result = 0;
    if (op == 100 || op == 103 || op == 108 || op == 111 || op == 115 ||
        op == 118 || op == 122 || op == 124 || op == 130) {
        int64_t id = p_new(kind, kind == P_BOOL ? a != 0 : a);
        pthread_mutex_unlock(&p_monitor);
        return id ? t_sys_ok(t_json_int(id)) : t_sys_err("IoError", "sync allocation failed", "");
    }
    PSync *s = p_find(a, kind);
    if (!s) goto invalid;
    switch (op) {
        case 101: case 104: case 105: case 109: case 121:
            result = t_json_bool(p_acquire(s, op, b));
            break;
        case 102: case 107:
            if (!s->value || (op == 107 && s->value != -1) || !pthread_equal(s->owner, pthread_self())) goto invalid;
            s->value = 0;
            pthread_cond_broadcast(&s->changed);
            break;
        case 106:
            if (s->value <= 0) goto invalid;
            if (!--s->value) pthread_cond_broadcast(&s->changed);
            break;
        case 110:
            if (b < 0 || s->value > INT64_MAX - b) goto invalid;
            s->value += b;
            pthread_cond_broadcast(&s->changed);
            break;
        case 112: {
            PSync *m = p_find(b, P_MUTEX);
            if (!m || !m->value || !pthread_equal(m->owner, pthread_self())) goto invalid;
            result = t_json_bool(p_cond_wait(s, m, c));
            break;
        }
        case 113: case 114:
            for (PWaiter *w = s->waiters; w; w = w->next) {
                if (w->notified) continue;
                w->notified = 1;
                if (op == 113) break;
            }
            pthread_cond_broadcast(&s->changed);
            break;
        case 116: result = t_json_bool(!s->value); s->value = 1; break;
        case 117: case 131: result = t_json_bool(s->value != 0); break;
        case 119: case 120: {
            int64_t delta = op == 120 ? -1 : b;
            if (delta < -s->value || delta > INT64_MAX - s->value) goto invalid;
            s->value += delta;
            if (!s->value) pthread_cond_broadcast(&s->changed);
            break;
        }
        case 123: result = t_json_int(p_barrier(s, b)); break;
        case 125: result = t_json_int(s->value); break;
        case 126: s->value = b; break;
        case 127: case 128:
            result = t_json_int(s->value);
            s->value = (int64_t)((uint64_t)s->value + (op == 127 ? (uint64_t)b : 0ULL - (uint64_t)b));
            break;
        case 129: case 133:
            result = t_json_bool(s->value == b);
            if (s->value == b) s->value = c;
            break;
        case 132: s->value = b != 0; break;
        default: goto invalid;
    }
    pthread_mutex_unlock(&p_monitor);
    return t_sys_ok(result);
invalid:
    pthread_mutex_unlock(&p_monitor);
    return t_sys_err("InvalidState", "invalid sync handle or operation", "");
}


static int t_posix_atomic_order(slot_t raw) {
    static const struct { const char *name; size_t len; } names[] = {
        { "relaxed", 7 }, { "acquire", 7 }, { "release", 7 },
        { "acq_rel", 7 }, { "seq_cst", 7 }
    };
    TWangStr *str = (TWangStr *)(intptr_t)raw;
    if (str != NULL && str->data != NULL) {
        for (int i = 0; i < (int)(sizeof(names) / sizeof(names[0])); ++i) {
            if (str->len == names[i].len && memcmp(str->data, names[i].name, str->len) == 0) {
                return i;
            }
        }
    }
    return -1;
}

/* Ordered atomics are serialized by the POSIX monitor, which is at least as
 * strong as each requested order. The order names are still validated so a
 * typo or unsupported load/store order is rejected exactly like Windows. */
slot_t wang_posix_atomic(int64_t op, slot_t id, slot_t a, slot_t b, slot_t raw_order) {
    int order = t_posix_atomic_order(raw_order);
    switch (op) {
        case 125: case 131:
            if (order < 0 || order == 2 || order == 3)
                return t_sys_err("InvalidArgument", "invalid memory order for atomic load", "");
            break;
        case 126: case 132:
            if (order < 0 || order == 1 || order == 3)
                return t_sys_err("InvalidArgument", "invalid memory order for atomic store", "");
            break;
        case 127: case 128: case 129: case 133:
            if (order < 0)
                return t_sys_err("InvalidArgument", "invalid memory order for atomic read-modify-write", "");
            break;
        default: return t_sys_err("InvalidState", "unknown atomic operation", "");
    }
    enum PKind kind = (op >= 131) ? P_BOOL : P_I64;
    pthread_mutex_lock(&p_monitor);
    PSync *s = p_find(id, kind);
    if (!s) {
        pthread_mutex_unlock(&p_monitor);
        return t_sys_err("InvalidState", "unknown atomic handle", "");
    }
    slot_t result = 0;
    switch (op) {
        case 125: result = t_sys_ok(t_json_int(s->value)); break;
        case 126: s->value = a; result = t_sys_ok(0); break;
        case 127:
            result = t_sys_ok(t_json_int(s->value));
            s->value = (int64_t)((uint64_t)s->value + (uint64_t)a);
            break;
        case 128:
            result = t_sys_ok(t_json_int(s->value));
            s->value = (int64_t)((uint64_t)s->value - (uint64_t)a);
            break;
        case 129:
            if (s->value == a) { s->value = b; result = t_sys_ok(t_json_bool(1)); }
            else result = t_sys_ok(t_json_bool(0));
            break;
        case 131: result = t_sys_ok(t_json_bool(s->value != 0)); break;
        case 132: s->value = a != 0 ? 1 : 0; result = t_sys_ok(0); break;
        case 133:
            if ((s->value != 0) == (a != 0)) { s->value = b != 0 ? 1 : 0; result = t_sys_ok(t_json_bool(1)); }
            else result = t_sys_ok(t_json_bool(0));
            break;
    }
    pthread_mutex_unlock(&p_monitor);
    return result;
}
