/* Length-prefixed RPC. Worker sockets are private, not Wang net handles.
 * Lock protects registry, per-server lists and counters. Never do blocking
 * socket IO or wait for the acceptor while holding it. */
#define RPC_MAX (16u * 1024u * 1024u)
#if defined(_WIN32)
extern void *CreateThread(void *, t_u64, unsigned long (*)(void *), void *, unsigned long, unsigned long *);
extern void Sleep(unsigned long);
extern int shutdown(t_u64, int);
extern int ioctlsocket(t_u64, long, unsigned long *);

#define RPC_NONBLOCK ((long)0x8004667e)
typedef struct RpcConn RpcConn;
typedef struct RpcServer {
    struct RpcServer *next;
    int64_t id, listener, addr, count, failures;
    t_u64 socket;
    int add, stopping, forced;
    void *thread;
    RpcConn *connections;
} RpcServer;
struct RpcConn {
    RpcServer *server;
    RpcConn *next;
    t_u64 socket;
};
static void *rpc_lock;
static RpcServer *rpc_servers;
static int64_t rpc_next;

#endif

static t_u64 rpc_load(const char *p, int len) {
    t_u64 v = 0;
    while (len) v = (v << 8) | (unsigned char)p[--len];
    return v;
}
static void rpc_store(char *p, t_u64 v, int len) {
    for (int i = 0; i < len; ++i, v >>= 8) p[i] = (char)(v & 255);
}

slot_t wang_frame_codec(int64_t op, slot_t a, slot_t b, slot_t unused) {
    (void)unused;
    TWangStr *data = (TWangStr *)(intptr_t)a;
    if (op == 206) {
        if (!data || data->len > RPC_MAX) { wang_fail("server: invalid payload", 23); return 0; }
        TWangStr *frame = t_wstr_new(0, data->len + 4);
        if (!frame) { wang_fail("server: allocation failed", 25); return 0; }
        rpc_store(frame->data, data->len, 4);
        for (t_u64 i = 0; i < data->len; ++i) frame->data[i + 4] = data->data[i];
        return (intptr_t)frame;
    }
    if (op == 207) return data && data->len >= 4 ? (int64_t)rpc_load(data->data, 4) : -1;
    if (op == 208) {
        TWangStr *pair = t_wstr_new(0, 16);
        if (!pair) { wang_fail("server: allocation failed", 25); return 0; }
        rpc_store(pair->data, a, 8);
        rpc_store(pair->data + 8, b, 8);
        return (intptr_t)pair;
    }
    if (op == 209) return data && data->len >= 8 ? (int64_t)rpc_load(data->data, 8) : 0;
    return 0;
}

#if defined(_WIN32)
typedef struct { t_u64 socket; short events, revents; } RpcPollFd;
extern int WSAPoll(RpcPollFd *fds, unsigned long count, int timeout_ms);
static int rpc_io(RpcConn *c, char *p, int len, int writing) {
    RpcPollFd fd = {c->socket, writing ? 0x0010 : 0x0100, 0};
    while (len > 0) {
        int n = writing ? send(c->socket, p, len, 0) : recv(c->socket, p, len, 0);
        if (n < 0 && WSAGetLastError() == 10035) { /* WSAEWOULDBLOCK */
            AcquireSRWLockExclusive(&rpc_lock);
            int forced = c->server->forced;
            ReleaseSRWLockExclusive(&rpc_lock);
            if (forced || WSAPoll(&fd, 1, 20) < 0) return 0;
            continue;
        }
        if (n <= 0) return 0;
        p += n;
        len -= n;
    }
    return 1;
}
static unsigned long rpc_worker(void *arg) {
    RpcConn *c = (RpcConn *)arg;
    RpcServer *s = c->server;
    char head[4];
    while (rpc_io(c, head, 4, 0)) {
        t_u64 len = rpc_load(head, 4);
        if (!len || len > RPC_MAX) break;
        char *data = (char *)t_alloc(len);
        if (!data) break;
        int ok = rpc_io(c, data, (int)len, 0);
        if (ok && s->add) {
            if (len < 16) len = 0;
            else {
                rpc_store(data, rpc_load(data, 8) + rpc_load(data + 8, 8), 8);
                len = 8;
            }
            rpc_store(head, len, 4);
        }
        ok = ok && rpc_io(c, head, 4, 1) && rpc_io(c, data, (int)len, 1);
        t_free(data);
        if (!ok) break;
    }
    AcquireSRWLockExclusive(&rpc_lock);
    RpcConn **link = &s->connections;
    while (*link != c) link = &(*link)->next;
    *link = c->next;
    closesocket(c->socket);
    --s->count;
    ReleaseSRWLockExclusive(&rpc_lock);
    t_free(c);
    return 0;
}

static unsigned long rpc_accept(void *arg) {
    RpcServer *s = (RpcServer *)arg;
    for (;;) {
        AcquireSRWLockExclusive(&rpc_lock);
        int done = s->stopping;
        ReleaseSRWLockExclusive(&rpc_lock);
        if (done) break;
        t_u64 sock = accept(s->socket, 0, 0);
        if (sock == T_NET_INVALID) { Sleep(1); continue; }
        unsigned long nonblocking = 1;
        if (ioctlsocket(sock, RPC_NONBLOCK, &nonblocking)) { closesocket(sock); continue; }
        RpcConn *c = (RpcConn *)t_alloc(sizeof(RpcConn));
        AcquireSRWLockExclusive(&rpc_lock);
        void *worker = 0;
        if (c && !s->stopping) {
            c->server = s;
            c->socket = sock;
            c->next = s->connections;
            worker = CreateThread(0, 0, rpc_worker, c, 0, 0);
        }
        if (worker) { s->connections = c; ++s->count; }
        else if (!s->stopping) ++s->failures;
        ReleaseSRWLockExclusive(&rpc_lock);
        if (worker) CloseHandle(worker);
        else { closesocket(sock); if (c) t_free(c); }
    }
    return 0;
}

/* sys dispatch uses slots, not JSON envelopes, on the success path. */
slot_t wang_win_server(int64_t op, slot_t a, slot_t b, slot_t unused) {
    (void)unused;
    if (op == 200) {
        int64_t handle = wang_win_net(T_SYS_NET_LISTEN, a, 0, 0);
        if (!handle) return 0;
        RpcServer *s = (RpcServer *)t_alloc(sizeof(RpcServer));
        unsigned long nonblock = 1;
        t_u64 socket = t_net_lookup(handle, TN_LISTENER, 0, 1);
        if (!s || ioctlsocket(socket, RPC_NONBLOCK, &nonblock)) {
            wang_win_net(T_SYS_NET_CLOSE, handle, 0, 0);
            if (s) t_free(s);
            t_net_fail("server: cannot initialize listener");
            return 0;
        }
        t_zero(s, sizeof(*s));
        s->listener = handle;
        s->socket = socket;
        s->addr = wang_win_net(T_SYS_NET_LOCAL_ADDR, handle, 0, 0);
        AcquireSRWLockExclusive(&rpc_lock);
        s->id = ++rpc_next;
        s->next = rpc_servers;
        rpc_servers = s;
        ReleaseSRWLockExclusive(&rpc_lock);
        return s->id;
    }
    AcquireSRWLockExclusive(&rpc_lock);
    RpcServer *s = rpc_servers;
    while (s && s->id != a) s = s->next;
    slot_t result = 0;
    const char *error = 0;
    if (!s) error = "server: unknown handle";
    else if (op == 203) result = s->count;
    else if (op == 204) result = s->addr;
    else if (op == 205) result = s->failures;
    else if (s->stopping) error = "server: already stopped";
    else if (op == 201) {
        TWangStr *mode = (TWangStr *)(intptr_t)b;
        if (s->thread) error = "server: already started";
        else {
            s->add = mode && mode->len == 3 && mode->data[0] == 'a'
                && mode->data[1] == 'd' && mode->data[2] == 'd';
            s->thread = CreateThread(0, 0, rpc_accept, s, 0, 0);
            if (!s->thread) error = "server: cannot start acceptor";
        }
    } else if (op == 202) {
        s->stopping = 1;
        ReleaseSRWLockExclusive(&rpc_lock);
        t_u64 start = GetTickCount64();
        if (s->thread) {
            WaitForSingleObject(s->thread, 0xffffffffu);
            CloseHandle(s->thread);
        }
        wang_win_net(T_SYS_NET_CLOSE, s->listener, 0, 0);
        AcquireSRWLockExclusive(&rpc_lock);
        while (s->count && b > 0 && GetTickCount64() - start < (t_u64)b) {
            ReleaseSRWLockExclusive(&rpc_lock);
            Sleep(1);
            AcquireSRWLockExclusive(&rpc_lock);
        }
        s->forced = 1;
        for (RpcConn *c = s->connections; c; c = c->next) shutdown(c->socket, 2);
        while (s->count) {
            ReleaseSRWLockExclusive(&rpc_lock);
            Sleep(1);
            AcquireSRWLockExclusive(&rpc_lock);
        }
        result = (GetTickCount64() - start) * 1000;
    }
    ReleaseSRWLockExclusive(&rpc_lock);
    if (error) t_net_fail(error);
    return result;
}
#undef RPC_NONBLOCK
#undef RPC_MAX

#endif /* _WIN32 */
