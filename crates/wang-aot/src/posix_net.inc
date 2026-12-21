/* Hosted sockets. The registry owns a single descriptor per live handle.
 * An operation borrows a CLOEXEC duplicate so another thread closing the
 * handle cannot redirect in-flight I/O to a reused descriptor. */
#include <ctype.h>
#include <netdb.h>
#include <netinet/in.h>
#include <netinet/tcp.h>
#include <poll.h>
#include <stdarg.h>
#include <sys/socket.h>
#include <sys/time.h>

/* Defined in runtime_types.c; forward-declared so recoverable net entries can
 * build the boxed Result cell before that definition is reached. */
int64_t wang_result_new(int64_t tag, slot_t payload);

enum PxSocketKind { PX_ANY, PX_LISTENER, PX_STREAM, PX_UDP };
typedef struct PxSocket {
    struct PxSocket *next;
    int64_t id;
    int fd;
    enum PxSocketKind kind;
} PxSocket;
static pthread_mutex_t pn_guard = PTHREAD_MUTEX_INITIALIZER;
static PxSocket *pn_list;
static int64_t pn_next;

static int64_t pn_fail(const char *format, ...) {
    char msg[512];
    va_list args;
    va_start(args, format);
    vsnprintf(msg, sizeof(msg), format, args);
    va_end(args);
    /* Native net transport failures (connect/accept/recv/send) cross the
     * trap boundary with the same stable IO-unavailable label as the VM. */
    char labelled[512];
    snprintf(labelled, sizeof(labelled), "[E_TRAP_IO_UNAVAILABLE] %s", msg);
    wang_fail(labelled, (int64_t)strlen(labelled));
    return 0;
}

static int64_t pn_register(int fd, enum PxSocketKind kind) {
    PxSocket *s = malloc(sizeof(*s));
    if (!s) { close(fd); return pn_fail("net: cannot allocate handle"); }
    pthread_mutex_lock(&pn_guard);
    int64_t id = ++pn_next;
    *s = (PxSocket){pn_list, id, fd, kind};
    pn_list = s;
    pthread_mutex_unlock(&pn_guard);
    return id;
}

static int pn_borrow(int64_t id, enum PxSocketKind expected, enum PxSocketKind *actual, int trap) {
    pthread_mutex_lock(&pn_guard);
    PxSocket *s = pn_list;
    while (s && s->id != id) s = s->next;
    enum PxSocketKind kind = s ? s->kind : PX_ANY;
    int fd = s && (!expected || kind == expected) ? fcntl(s->fd, F_DUPFD_CLOEXEC, 0) : -1;
    int error = errno;
    pthread_mutex_unlock(&pn_guard);
    if (!kind) { if (trap) pn_fail("unknown network handle %lld", (long long)id); }
    else if (expected && expected != kind) {
        if (trap)
            pn_fail("handle %lld is not a %s", (long long)id, expected == PX_STREAM ? "TCP stream" :
                    expected == PX_LISTENER ? "TCP listener" : "UDP socket");
    }
    else if (fd < 0) { if (trap) pn_fail("network handle %lld: %s", (long long)id, strerror(error)); }
    if (actual) *actual = kind;
    return fd;
}

static slot_t pn_close(int64_t id) {
    pthread_mutex_lock(&pn_guard);
    PxSocket **link = &pn_list;
    while (*link && (*link)->id != id) link = &(*link)->next;
    PxSocket *s = *link;
    if (s) *link = s->next;
    pthread_mutex_unlock(&pn_guard);
    if (!s) return pn_fail("unknown network handle %lld", (long long)id);
    if (s->kind == PX_STREAM) shutdown(s->fd, SHUT_RDWR);
    close(s->fd);
    free(s);
    return 0;
}

/* Only host:decimal-port and [IPv6]:decimal-port. No service-name
 * lookup, implicit schemes or truncation at an embedded NUL. */
static const char *pn_resolve(const char *addr, int type, struct addrinfo **out) {
    const char *colon = addr ? strrchr(addr, ':') : NULL;
    if (!colon || colon == addr || !colon[1]) return "invalid socket address";
    size_t n = (size_t)(colon - addr);
    if (*addr == '[') {
        if (n < 3 || colon[-1] != ']') return "invalid IPv6 address";
        ++addr;
        n -= 2;
    } else if (memchr(addr, ':', n)) return "expected [IPv6]:port";
    char host[1025];
    if (n >= sizeof(host)) return "host too long";
    memcpy(host, addr, n);
    host[n] = 0;
    unsigned port = 0;
    for (const char *p = colon + 1; *p; ++p) {
        if (*p < '0' || *p > '9' || (port = port * 10 + (unsigned)(*p - '0')) > 65535)
            return "invalid port";
    }
    struct addrinfo hints = {0};
    hints.ai_socktype = type;
    hints.ai_family = AF_UNSPEC;
    hints.ai_flags = AI_NUMERICSERV;
    int rc = getaddrinfo(host, colon + 1, &hints, out);
    return rc ? gai_strerror(rc) : NULL;
}

static int pn_setup(int fd) {
    if (fd < 0) return -1;
#if !defined(__linux__)
    if (fcntl(fd, F_SETFD, FD_CLOEXEC) < 0) goto fail;
#endif
#if defined(SO_NOSIGPIPE)
    int yes = 1;
    if (setsockopt(fd, SOL_SOCKET, SO_NOSIGPIPE, &yes, sizeof(yes))) goto fail;
#endif
    return fd;
#if !defined(__linux__) || defined(SO_NOSIGPIPE)
fail: {
    int error = errno;
    close(fd);
    errno = error;
    return -1;
}
#endif
}

static int pn_open_recoverable(slot_t address, enum PxSocketKind kind) {
    const char *addr = px_text(address);
    struct addrinfo *all = NULL;
    if (pn_resolve(addr, kind == PX_UDP ? SOCK_DGRAM : SOCK_STREAM, &all)) {
        freeaddrinfo(all);
        return -1;
    }
    int fd = -1, error = EADDRNOTAVAIL;
    for (struct addrinfo *it = all; it; it = it->ai_next) {
        int type = it->ai_socktype;
#if defined(__linux__)
        type |= SOCK_CLOEXEC;
#endif
        fd = pn_setup(socket(it->ai_family, type, it->ai_protocol));
        if (fd < 0) { error = errno; continue; }
        int yes = 1;
        if (kind == PX_STREAM) {
            if (!connect(fd, it->ai_addr, it->ai_addrlen)) {
                setsockopt(fd, IPPROTO_TCP, TCP_NODELAY, &yes, sizeof(yes));
                break;
            }
        } else {
            if (kind == PX_LISTENER) setsockopt(fd, SOL_SOCKET, SO_REUSEADDR, &yes, sizeof(yes));
            if (!bind(fd, it->ai_addr, it->ai_addrlen) &&
                (kind != PX_LISTENER || !listen(fd, SOMAXCONN))) break;
        }
        error = errno;
        close(fd);
        fd = -1;
    }
    freeaddrinfo(all);
    return fd;
}

static int pn_open(slot_t address, enum PxSocketKind kind) {
    const char *addr = px_text(address);
    const char *action = kind == PX_STREAM ? "connect" : kind == PX_UDP ? "bind udp" : "bind";
    int fd = pn_open_recoverable(address, kind);
    if (fd < 0) pn_fail("%s %s: %s", action, addr, strerror(errno));
    return fd;
}

static int pn_accept(int listener) {
    int fd;
    do {
#if defined(__linux__)
        fd = accept4(listener, NULL, NULL, SOCK_CLOEXEC);
#else
        fd = accept(listener, NULL, NULL);
#endif
    } while (fd < 0 && errno == EINTR);
    return pn_setup(fd);
}

static slot_t pn_address(int fd, int peer) {
    struct sockaddr_storage ss;
    socklen_t len = sizeof(ss);
    struct sockaddr *sa = (struct sockaddr *)&ss;
    if (peer ? getpeername(fd, sa, &len) : getsockname(fd, sa, &len)) return 0;
    char host[128], port[8], addr[144];
    int error = getnameinfo(sa, len, host, sizeof(host), port, sizeof(port),
                            NI_NUMERICHOST | NI_NUMERICSERV);
    if (error) { errno = EINVAL; return 0; }
    snprintf(addr, sizeof(addr), sa->sa_family == AF_INET6 ? "[%s]:%s" : "%s:%s", host, port);
    return px_string(addr);
}

static int pn_send_full(int fd, const char *data, size_t len) {
    while (len) {
#if defined(MSG_NOSIGNAL)
        ssize_t n = send(fd, data, len, MSG_NOSIGNAL);
#else
        ssize_t n = send(fd, data, len, 0);
#endif
        if (n < 0 && errno == EINTR) continue;
        if (n <= 0) return n < 0 ? errno : EPIPE;
        data += n;
        len -= (size_t)n;
    }
    return 0;
}

static ssize_t pn_recv(int fd, char *data, size_t len) {
    ssize_t n;
    do { n = recv(fd, data, len, 0); } while (n < 0 && errno == EINTR);
    return n;
}

/* One receive, not read_exact. UDP returns just the first datagram and
 * discards a truncated tail. TCP permits the caller to assemble a frame. */
static ssize_t pn_read(int64_t id, int udp, char *dst, size_t size) {
    int fd = pn_borrow(id, udp ? PX_UDP : PX_STREAM, NULL, 1);
    if (fd < 0) return -1;
    ssize_t count = size || udp ? pn_recv(fd, dst, size) : 0;
    int error = errno;
    close(fd);
    if (count < 0) pn_fail("%srecv on handle %lld: %s", udp ? "udp " : "",
                           (long long)id, strerror(error));
    return count;
}

slot_t wang_posix_recv_into(int64_t op, slot_t id, slot_t bytes, slot_t offset, slot_t length) {
    TWangStr *buf = (TWangStr *)(intptr_t)bytes;
    if (!buf || offset < 0 || length < 0 || (uint64_t)offset > buf->len ||
        (uint64_t)length > buf->len - (uint64_t)offset) {
        return t_net_bad_window(offset, length, buf ? buf->len : 0);
    }
    ssize_t n = pn_read(id, op == 11, buf->data + offset, (size_t)length);
    return n < 0 ? 0 : n;
}

static slot_t pn_tcp_send(int64_t id, int hex, TWangStr *buf) {
    if (!buf) return pn_fail("net: expected TCP payload");
    const char *data = buf->data;
    size_t n = buf->len;
    unsigned char *decoded = NULL;
    if (hex) {
        while (n && isspace((unsigned char)*data)) { ++data; --n; }
        while (n && isspace((unsigned char)data[n - 1])) --n;
        decoded = malloc(n / 2 + 1);
        if (!decoded) return pn_fail("net.tcp_send_hex: allocation failed");
        if (t_sys_hex_dec(data, n, decoded)) {
            free(decoded);
            return pn_fail("net.tcp_send_hex: invalid hexadecimal data");
        }
        data = (const char *)decoded;
        n /= 2;
    }
    int fd = pn_borrow(id, PX_STREAM, NULL, 1);
    if (fd < 0) { free(decoded); return 0; }
    int error = pn_send_full(fd, data, n);
    close(fd);
    free(decoded);
    if (error) return pn_fail("send on handle %lld: %s", (long long)id, strerror(error));
    return (int64_t)n;
}

static slot_t pn_udp_send(int64_t id, const char *addr, TWangStr *buf) {
    if (!buf) return pn_fail("net: expected UDP payload");
    int fd = pn_borrow(id, PX_UDP, NULL, 1);
    if (fd < 0) return 0;
    struct addrinfo *all = NULL;
    const char *reason = pn_resolve(addr, SOCK_DGRAM, &all);
    if (reason) {
        close(fd);
        return pn_fail("udp send to %s: %s", addr ? addr : "", reason);
    }
    int error = EADDRNOTAVAIL;
    ssize_t n = -1;
    for (struct addrinfo *it = all; it; it = it->ai_next) {
        do {
            n = sendto(fd, buf->data, buf->len, 0, it->ai_addr, it->ai_addrlen);
        } while (n < 0 && errno == EINTR);
        if (n >= 0) break;
        error = errno;
    }
    freeaddrinfo(all);
    close(fd);
    if (n < 0) return pn_fail("udp send to %s: %s", addr, strerror(error));
    return n;
}

slot_t wang_posix_net(int64_t op, slot_t a, slot_t b, slot_t c) {
    switch (op) {
        case T_SYS_NET_CONNECT: case T_SYS_NET_LISTEN: case T_SYS_NET_UDP_BIND: {
            enum PxSocketKind kind = op == T_SYS_NET_CONNECT ? PX_STREAM :
                op == T_SYS_NET_LISTEN ? PX_LISTENER : PX_UDP;
            int fd = pn_open(a, kind);
            return fd < 0 ? 0 : pn_register(fd, kind);
        }
        case T_SYS_NET_TRY_CONNECT: {
            int fd = pn_open_recoverable(a, PX_STREAM);
            if (fd < 0) {
                /* Err(1): packed Result<bool,int32> — tag bit 1<<32, err payload 1. */
                return (slot_t)((1LL << 32) | 1);
            }
            int h = pn_register(fd, PX_STREAM);
            /* Probe reports reachability only; drop the connected handle. */
            pn_close(h);
            /* Ok(true): tag 0, bool payload 1. */
            return 1;
        }
        case T_SYS_NET_TRY_EXCHANGE: {
            /* Recoverable connect+send+recv round trip. Stage failures map to
             * distinct Err codes: 1 connect, 2 send, 3 receive. The Ok reply
             * is owned by the boxed Result cell; the socket closes on every
             * path, so no handle leaks into the registry. */
            int fd = pn_open_recoverable(a, PX_STREAM);
            if (fd < 0) return wang_result_new(1, 1);
            int h = pn_register(fd, PX_STREAM);
            TWangStr *payload = (TWangStr *)(intptr_t)b;
            const char *pdata = payload ? payload->data : "";
            size_t plen = payload ? payload->len : 0;
            if (pn_send_full(fd, pdata, plen)) {
                pn_close(h);
                return wang_result_new(1, 2);
            }
            size_t cap = 65536;
            char *buf = (char *)malloc(cap);
            if (!buf) {
                pn_close(h);
                return pn_fail("net: exchange allocation failed");
            }
            ssize_t n = pn_recv(fd, buf, cap);
            slot_t reply = 0;
            if (n >= 0) reply = t_utf8_lossy((TStrBuf){buf, n, (int64_t)cap});
            free(buf);
            pn_close(h);
            if (n < 0) return wang_result_new(1, 3);
            return wang_result_new(0, reply);
        }
        case T_SYS_NET_TRY_SEND: {
            /* Recoverable stream send. Failure packs Err(2); Ok carries the
             * number of bytes written in the low payload word. */
            TWangStr *payload = (TWangStr *)(intptr_t)b;
            int fd = pn_borrow(a, PX_STREAM, NULL, 0);
            if (fd < 0) return (slot_t)((1LL << 32) | 2);
            const char *pdata = payload ? payload->data : "";
            size_t plen = payload ? payload->len : 0;
            int error = pn_send_full(fd, pdata, plen);
            close(fd);
            if (error) return (slot_t)((1LL << 32) | 2);
            return (slot_t)(plen & 0xFFFFFFFFLL);
        }
        case T_SYS_NET_TRY_RECV: {
            /* Recoverable stream receive. Failure builds Err(3); Ok reply is
             * owned by the boxed Result cell. */
            int32_t size = (int32_t)b;
            int limit = 65536;
            size = size < 1 ? 1 : size > limit ? limit : size;
            int fd = pn_borrow(a, PX_STREAM, NULL, 0);
            if (fd < 0) return wang_result_new(1, 3);
            char *buf = (char *)malloc((size_t)size);
            if (!buf) {
                close(fd);
                return pn_fail("net: recv allocation failed");
            }
            ssize_t n = pn_recv(fd, buf, (size_t)size);
            slot_t reply = 0;
            if (n >= 0) reply = t_utf8_lossy((TStrBuf){buf, n, (int64_t)size});
            free(buf);
            close(fd);
            if (n < 0) return wang_result_new(1, 3);
            return wang_result_new(0, reply);
        }
        case T_SYS_NET_ACCEPT: {
            int fd = pn_borrow(a, PX_LISTENER, NULL, 1);
            if (fd < 0) return 0;
            int client = pn_accept(fd);
            int error = errno;
            close(fd);
            if (client < 0) return pn_fail("accept on handle %lld: %s", (long long)a, strerror(error));
            return pn_register(client, PX_STREAM);
        }
        case T_SYS_NET_CLOSE: return pn_close(a);
        case T_SYS_NET_LOCAL_ADDR: case T_SYS_NET_PEER_ADDR: {
            enum PxSocketKind kind;
            int fd = pn_borrow(a, PX_ANY, &kind, 1);
            if (fd < 0) return 0;
            int peer = op == T_SYS_NET_PEER_ADDR;
            slot_t result = peer && kind == PX_LISTENER ? px_string("") : pn_address(fd, peer);
            int error = errno;
            close(fd);
            return result ? result : pn_fail("address on handle %lld: %s", (long long)a, strerror(error));
        }
        case T_SYS_NET_SET_TIMEOUT: {
            enum PxSocketKind kind;
            int fd = pn_borrow(a, PX_ANY, &kind, 1);
            if (fd < 0) return 0;
            if (kind == PX_LISTENER) {
                close(fd);
                return pn_fail("handle %lld does not support timeouts", (long long)a);
            }
            int32_t ms = (int32_t)b;
            if (ms < 0) ms = 0;
            struct timeval timeout = {ms / 1000, (ms % 1000) * 1000};
            int error = setsockopt(fd, SOL_SOCKET, SO_RCVTIMEO, &timeout, sizeof(timeout)) ? errno : 0;
            close(fd);
            return error ? pn_fail("set_timeout on handle %lld: %s", (long long)a, strerror(error)) : 0;
        }
        case T_SYS_NET_SEND: case T_SYS_NET_SEND_HEX:
            return pn_tcp_send(a, op == T_SYS_NET_SEND_HEX, (TWangStr *)(intptr_t)b);
        case T_SYS_NET_UDP_SEND:
            return pn_udp_send(a, px_text(b), (TWangStr *)(intptr_t)c);
        case T_SYS_NET_RECV: case T_SYS_NET_RECV_HEX: case T_SYS_NET_UDP_RECV: {
            int udp = op == T_SYS_NET_UDP_RECV;
            int32_t size = (int32_t)b;
            int limit = udp ? 65535 : 16 * 1024 * 1024;
            size = size < 1 ? 1 : size > limit ? limit : size;
            char *buf = malloc(size);
            if (!buf) return pn_fail("net: receive allocation failed");
            ssize_t n = pn_read(a, udp, buf, size);
            slot_t result = 0;
            if (n >= 0) result = op == T_SYS_NET_RECV_HEX ?
                t_sys_hex_enc((const unsigned char *)buf, n) : t_utf8_lossy((TStrBuf){buf, n, size});
            free(buf);
            return result;
        }
        default: return pn_fail("net: unknown operation");
    }
}
