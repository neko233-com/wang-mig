/* Sandbox paths are normalized for display, but operations resolve components
 * relative to a pinned directory FD, never by re-opening the absolute string. */
#include <dirent.h>
#include <fcntl.h>
#include <limits.h>
#include <sys/file.h>
#include <sys/stat.h>

enum { PX_READ = 1, PX_WRITE = 2, PX_DELETE = 4, PX_WALK = 8 };
static pthread_mutex_t px_fs_guard = PTHREAD_MUTEX_INITIALIZER;
static int px_caps = PX_READ | PX_WRITE | PX_WALK;
static int px_rootfd = -1;
static char px_root[PATH_MAX];
static uint64_t px_sequence;
static const int px_dir_flags = O_RDONLY | O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC;

static slot_t px_error(int code, const char *path) {
    const char *kind = "IoError";
    switch (code) {
        case ENOENT: kind = "NotFound"; break;
        case EACCES: case EPERM: kind = "PermissionDenied"; break;
        case EEXIST:
#if defined(EWOULDBLOCK) && EWOULDBLOCK != EAGAIN
        case EWOULDBLOCK:
#endif
        case EAGAIN: kind = "AlreadyExists"; break;
        case EINVAL: case EBADF: case ENAMETOOLONG: kind = "InvalidPath"; break;
        case ELOOP: kind = "SandboxViolation"; break;
    }
    return t_sys_err(kind, strerror(code), path);
}

static int px_init(void) {
    if (px_rootfd >= 0) return 0;
    const char *root = getenv("WANG_SANDBOX");
    if (!realpath(root && *root ? root : ".", px_root)) return errno;
    px_rootfd = open(px_root, px_dir_flags);
    return px_rootfd < 0 ? errno : 0;
}

static const char *px_text(slot_t slot) {
    TWangStr *s = (TWangStr *)(intptr_t)slot;
    return s && s->data && !memchr(s->data, 0, s->len) ? s->data : NULL;
}

static int px_normalize(const char *input, char *path) {
    if (!input || !input[strspn(input, " \t\r\n")]) return EINVAL;
    size_t root_len = strlen(px_root);
    strcpy(path, px_root);
    if (*input == '/' && root_len > 1) {
        if (strncmp(input, px_root, root_len) || (input[root_len] && input[root_len] != '/')) return ELOOP;
        input += root_len;
    }
    size_t len = root_len;
    while (*input) {
        input += strspn(input, "/");
        size_t n = strcspn(input, "/");
        if (!n) break;
        if (n == 2 && !memcmp(input, "..", 2)) {
            if (len <= root_len) return ELOOP;
            while (len > root_len && path[len - 1] != '/') len--;
            if (len > root_len) len--;
        } else if (n != 1 || *input != '.') {
            if (n > NAME_MAX || len + n + 1 >= PATH_MAX) return ENAMETOOLONG;
            if (path[len - 1] != '/') path[len++] = '/';
            memcpy(path + len, input, n);
            len += n;
        }
        input += n;
    }
    path[len] = 0;
    return 0;
}

typedef struct { int parent; const char *leaf; } PXPath;

/* Walk ancestors without following links. Parent FD is owned by caller on
 * success. A non-existing tail is permitted only for lexical operations. */
static int px_parent(const char *path, PXPath *p, int mkdirs, int allow_link) {
    const char *rel = path + strlen(px_root);
    if (*rel == '/') ++rel;
    int fd = openat(px_rootfd, ".", px_dir_flags);
    if (fd < 0) return errno;
    int error = 0;
    const char *slash;
    while ((slash = strchr(rel, '/'))) {
        char part[NAME_MAX + 1];
        size_t length = (size_t)(slash - rel);
        if (!length || length > NAME_MAX) { error = EINVAL; break; }
        memcpy(part, rel, length);
        part[length] = 0;
        if (mkdirs && mkdirat(fd, part, 0777) && errno != EEXIST) { error = errno; break; }
        int child = openat(fd, part, px_dir_flags);
        if (child < 0) {
            error = errno;
            struct stat st;
            if (!fstatat(fd, part, &st, AT_SYMLINK_NOFOLLOW) && S_ISLNK(st.st_mode)) error = ELOOP;
            break;
        }
        close(fd);
        fd = child;
        rel = slash + 1;
    }
    if (!*rel) rel = ".";
    if (!error && !allow_link) {
        struct stat st;
        if (fstatat(fd, rel, &st, AT_SYMLINK_NOFOLLOW)) {
            if (errno != ENOENT) error = errno;
        } else if (S_ISLNK(st.st_mode)) error = ELOOP;
    }
    if (error) { close(fd); return error; }
    p->parent = fd;
    p->leaf = rel;
    return 0;
}

static int px_write_all(int fd, const char *data, size_t n) {
    while (n) {
        ssize_t put = write(fd, data, n);
        if (put < 0 && errno == EINTR) continue;
        if (put <= 0) return put < 0 ? errno : EIO;
        n -= (size_t)put;
        data += put;
    }
    return 0;
}

static int px_store(PXPath p, int op, const char *data, size_t n) {
    char temp[80];
    int fd = -1;
    if (op == T_SYS_FS_WRITE_TEXT_ATOMIC) {
        for (int tries = 0; tries < 64; ++tries) {
            snprintf(temp, sizeof(temp), ".tmp-%ld-%llu", (long)getpid(), (unsigned long long)++px_sequence);
            if (!strcmp(temp, p.leaf)) continue;
            fd = openat(p.parent, temp, O_CREAT | O_EXCL | O_WRONLY | O_NOFOLLOW | O_CLOEXEC, 0600);
            if (fd >= 0 || errno != EEXIST) break;
        }
    } else {
        int flags = op == T_SYS_FS_APPEND_TEXT ? O_APPEND : O_TRUNC;
        fd = openat(p.parent, p.leaf, flags | O_WRONLY | O_CREAT | O_NOFOLLOW | O_CLOEXEC, 0666);
    }
    if (fd < 0) return errno;
    int error = px_write_all(fd, data, n);
    if (op == T_SYS_FS_WRITE_TEXT_ATOMIC && !error && fsync(fd)) error = errno;
    if (close(fd) && !error) error = errno;
    if (op == T_SYS_FS_WRITE_TEXT_ATOMIC) {
        if (!error && renameat(p.parent, temp, p.parent, p.leaf)) error = errno;
        if (error) unlinkat(p.parent, temp, 0);
    }
    return error;
}

static int px_read_all(PXPath p, char **data, size_t *n) {
    int fd = openat(p.parent, p.leaf, O_RDONLY | O_NOFOLLOW | O_CLOEXEC);
    if (fd < 0) return errno;
    size_t cap = 8192;
    char *buf = malloc(cap);
    size_t len = 0;
    int error = buf ? 0 : ENOMEM;
    while (!error) {
        if (len == cap) {
            if (cap > SIZE_MAX / 2) { error = EFBIG; break; }
            char *tmp = realloc(buf, cap *= 2);
            if (!tmp) { error = ENOMEM; break; }
            buf = tmp;
        }
        ssize_t got = read(fd, buf + len, cap - len);
        if (got < 0 && errno == EINTR) continue;
        if (got < 0) { error = errno; break; }
        if (!got) break;
        len += (size_t)got;
    }
    close(fd);
    if (error) { free(buf); return error; }
    *data = buf;
    *n = len;
    return 0;
}

/* Reject special files before opening them, then check the actual descriptor.
 * O_NONBLOCK also covers a FIFO substituted between those two checks. */
static slot_t px_read_hex_limited(PXPath p, const char *path, size_t limit) {
    struct stat before, held;
    int rc;
    do { rc = fstatat(p.parent, p.leaf, &before, AT_SYMLINK_NOFOLLOW); } while (rc && errno == EINTR);
    if (rc) return px_error(errno, path);
    if (S_ISLNK(before.st_mode)) return px_error(ELOOP, path);
    if (!S_ISREG(before.st_mode)) return px_error(EINVAL, path);

    int fd;
    do {
        fd = openat(p.parent, p.leaf, O_RDONLY | O_NOFOLLOW | O_NONBLOCK | O_NOCTTY | O_CLOEXEC);
    } while (fd < 0 && errno == EINTR);
    if (fd < 0) return px_error(errno, path);
    do { rc = fstat(fd, &held); } while (rc && errno == EINTR);
    int err = 0;
    if (rc) err = errno;
    else if (!S_ISREG(held.st_mode)) err = EINVAL;
    else if (before.st_dev != held.st_dev || before.st_ino != held.st_ino) err = ELOOP;
    unsigned char scratch[4096];
    char *hex = NULL;
    size_t used = 0, capacity = 0;
    int exceeded = 0;
    while (!err) {
        /* At the limit (including zero), probe EOF without retaining the byte. */
        size_t want = used == limit ? 1 : limit - used;
        if (want > sizeof(scratch)) want = sizeof(scratch);
        ssize_t got = read(fd, scratch, want);
        if (got < 0 && errno == EINTR) continue;
        if (got < 0) { err = errno; break; }
        if (!got) break;
        if ((size_t)got > want) { err = EIO; break; }
        if (used == limit) { exceeded = 1; break; }
        /* Capacity counts input bytes. The caller checked limit <= 1 MiB.
         * Allocate only for data actually read, never from st_size. */
        size_t need = used + (size_t)got;
        if (need > capacity) {
            size_t grow = capacity * 2;
            if (grow < need) grow = need;
            if (grow > limit) grow = limit;
            char *next = realloc(hex, grow * 2);
            if (!next) { err = ENOMEM; break; }
            hex = next;
            capacity = grow;
        }
        for (size_t i = 0; i < (size_t)got; ++i) {
            hex[2 * used] = t_hex_digits[scratch[i] >> 4];
            hex[2 * used + 1] = t_hex_digits[scratch[i] & 15];
            ++used;
        }
    }
    if (close(fd) && !err && !exceeded) err = errno;
    slot_t value = 0;
    if (!err && !exceeded) {
        value = t_sys_str(hex ? hex : "", (int64_t)(used * 2));
        if (!value) err = ENOMEM;
    }
    free(hex);
    if (exceeded) return t_sys_err("LimitExceeded", "file exceeds the byte limit", path);
    return err ? px_error(err, path) : t_sys_ok(value);
}

/* A handle is a generation-independent token, never the reusable OS fd. */
typedef struct PXStream {
    int64_t id;
    int fd;
    int mode;
    struct PXStream *next;
} PXStream;
static PXStream *px_streams;

static int px_open_stream(PXPath p, int op, slot_t *result) {
    int flags = O_CLOEXEC | O_NOFOLLOW;
    if (op == T_SYS_FS_OPEN_READER) {
        flags |= O_RDONLY;
    } else if (op == T_SYS_FS_LOCK) {
        /* Do not truncate an existing companion file. O_RDWR lets flock
         * establish the same cross-process exclusive lease on all POSIX
         * hosts without changing bytes. */
        flags |= O_RDWR | O_CREAT;
    } else {
        flags |= O_WRONLY | O_CREAT;
        if (op == T_SYS_FS_OPEN_WRITER) flags |= O_TRUNC;
        if (op == T_SYS_FS_OPEN_APPEND) flags |= O_APPEND;
    }
    int fd = openat(p.parent, p.leaf, flags, 0666);
    if (fd < 0) return errno;
    if (op == T_SYS_FS_LOCK) {
        struct stat item, held;
        if (fstat(fd, &item)) { int e = errno; close(fd); return e; }
        for (PXStream *s = px_streams; s; s = s->next) {
            if (s->mode == op && !fstat(s->fd, &held) &&
                held.st_dev == item.st_dev && held.st_ino == item.st_ino) {
                close(fd);
                return EEXIST;
            }
        }
        if (flock(fd, LOCK_EX | LOCK_NB) != 0) {
            int e = errno;
            close(fd);
            return (e == EWOULDBLOCK || e == EAGAIN) ? EEXIST : e;
        }
    }
    PXStream *s = malloc(sizeof(*s));
    if (!s) { close(fd); return ENOMEM; }
    s->fd = fd;
    s->id = (int64_t)++px_sequence;
    s->next = px_streams;
    s->mode = op;
    px_streams = s;
    *result = t_json_int(s->id);
    return 0;
}

static slot_t px_stream(int64_t op, slot_t a, slot_t b, slot_t c) {
    PXStream **link = &px_streams;
    while (*link && (*link)->id != a) link = &(*link)->next;
    PXStream *s = *link;
    if (!s || ((s->mode == T_SYS_FS_LOCK) != (op == T_SYS_FS_UNLOCK))) return px_error(EBADF, "");
    if (op == T_SYS_FS_CLOSE || op == T_SYS_FS_UNLOCK) {
        *link = s->next;
        int err = close(s->fd) ? errno : 0;
        free(s);
        return err ? px_error(err, "") : t_sys_ok(0);
    }
    if (op == T_SYS_FS_SEEK) {
        if (c < 0 || c > 2) return px_error(EINVAL, "");
        off_t off = lseek(s->fd, (off_t)b, c == 0 ? SEEK_SET : c == 1 ? SEEK_CUR : SEEK_END);
        return off < 0 ? px_error(errno, "") : t_sys_ok(t_json_int(off));
    }
    if (op == T_SYS_FS_WRITE_CHUNK) {
        TWangStr *data = (TWangStr *)(intptr_t)b;
        if (s->mode == T_SYS_FS_OPEN_READER || !data) return px_error(EBADF, "");
        if (!(px_caps & PX_WRITE)) return px_error(EACCES, "");
        int err = px_write_all(s->fd, data->data, data->len);
        return err ? px_error(err, "") : t_sys_ok(t_json_int(data->len));
    }
    if (s->mode != T_SYS_FS_OPEN_READER) return px_error(EBADF, "");
    if (!(px_caps & PX_READ)) return px_error(EACCES, "");
    size_t cap = b <= 0 ? 1 : b > 1048576 ? 1048576 : (size_t)b;
    char *buf = malloc(cap);
    if (!buf) return px_error(ENOMEM, "");
    ssize_t n;
    do { n = read(s->fd, buf, cap); } while (n < 0 && errno == EINTR);
    int err = n < 0 ? errno : 0;
    slot_t value = 0;
    if (!err) {
        TStrBuf chunk = {buf, (int64_t)n, cap};
        slot_t data = t_utf8_lossy(chunk);
        value = wang_map_new();
        wang_json_set(value, px_string("data"), data);
        wang_json_set(value, px_string("eof"), t_json_bool(!n));
    }
    free(buf);
    return err ? px_error(err, "") : t_sys_ok(value);
}

static slot_t px_metadata(const struct stat *s) {
    slot_t m = wang_map_new();
#if defined(__APPLE__)
    struct timespec modified = s->st_mtimespec;
#else
    struct timespec modified = s->st_mtim;
#endif
    int64_t ms = (int64_t)modified.tv_sec * 1000 + modified.tv_nsec / 1000000;
    wang_json_set(m, px_string("modified"), t_json_int(ms));
    wang_json_set(m, px_string("size"), t_json_int(s->st_size));
    wang_json_set(m, px_string("is_file"), t_json_bool(S_ISREG(s->st_mode)));
    wang_json_set(m, px_string("is_dir"), t_json_bool(S_ISDIR(s->st_mode)));
    wang_json_set(m, px_string("is_symlink"), t_json_bool(S_ISLNK(s->st_mode)));
    wang_json_set(m, px_string("permissions"), t_json_int(s->st_mode));
    return m;
}

typedef struct { char **items; size_t len, cap; } PXNames;
static int px_compare_path(const char *a, const char *b) {
    /* Component order: descendants of "a" sort before sibling "a-copy". */
    while (*a && *b) {
        if (*a == '/' || *b == '/') {
            if (*a == '/' && *b != '/') return -1;
            if (*a != '/' && *b == '/') return 1;
        }
        if (*a != *b) return (unsigned char)*a < (unsigned char)*b ? -1 : 1;
        ++a;
        ++b;
    }
    if (*a == *b) return 0;
    return *a ? 1 : -1;
}

static int px_compare(const void *a, const void *b) {
    return px_compare_path(*(const char *const *)a, *(const char *const *)b);
}

/* Never descend into a symlink, including when removing a whole tree.
 * Ownership of fd passes to fdopendir, then to closedir. */
static int px_tree(int fd, char *prefix, size_t len, PXNames *names, int depth) {
    if (depth > 128) { close(fd); return ENAMETOOLONG; }
    DIR *dir = fdopendir(fd);
    if (!dir) { int err = errno; close(fd); return err; }
    int err = 0;
    for (;;) {
        errno = 0;
        struct dirent *entry = readdir(dir);
        if (!entry) { err = errno; break; }
        const char *name = entry->d_name;
        if (!strcmp(name, ".") || !strcmp(name, "..")) continue;
        struct stat st;
        if (fstatat(fd, name, &st, AT_SYMLINK_NOFOLLOW)) { err = errno; break; }
        size_t n = strlen(name);
        size_t start = len + (len != 0);
        if (start + n >= PATH_MAX) { err = ENAMETOOLONG; break; }
        if (len) prefix[len] = '/';
        memcpy(prefix + start, name, n + 1);
        if (names) {
            if (names->len == names->cap) {
                size_t cap = names->cap ? names->cap * 2 : 32;
                char **items = realloc(names->items, cap * sizeof(char *));
                if (!items) { err = ENOMEM; break; }
                names->items = items;
                names->cap = cap;
            }
            char *item = strdup(prefix);
            if (!item) { err = ENOMEM; break; }
            names->items[names->len++] = item;
        }
        if (S_ISDIR(st.st_mode)) {
            int sub = openat(fd, name, px_dir_flags);
            if (sub < 0) { err = errno; break; }
            err = px_tree(sub, prefix, start + n, names, depth + 1);
            if (err) break;
        }
        if (!names && unlinkat(fd, name, S_ISDIR(st.st_mode) ? AT_REMOVEDIR : 0)) { err = errno; break; }
    }
    closedir(dir);
    return err;
}

static int px_directory(PXPath p, int remove, slot_t *result) {
    int fd = openat(p.parent, p.leaf, px_dir_flags);
    if (fd < 0) return errno;
    PXNames names = {0};
    char prefix[PATH_MAX];
    int error = px_tree(fd, prefix, 0, remove ? NULL : &names, 0);
    if (remove) {
        if (!error && unlinkat(p.parent, p.leaf, AT_REMOVEDIR)) error = errno;
        return error;
    }
    if (!error) {
        if (names.len > 1) qsort(names.items, names.len, sizeof(char *), px_compare);
        *result = wang_list_new();
        for (size_t i = 0; i < names.len; ++i) wang_list_push(*result, px_string(names.items[i]));
    }
    for (size_t i = 0; i < names.len; ++i) free(names.items[i]);
    free(names.items);
    return error;
}

static int px_temp(const char *prefix, int directory, slot_t *result) {
    if (!prefix || strchr(prefix, '/') || strchr(prefix, '\\')) return EINVAL;
    if (mkdirat(px_rootfd, ".wang-tmp", 0700) && errno != EEXIST) return errno;
    int base = openat(px_rootfd, ".wang-tmp", px_dir_flags);
    if (base < 0) {
        struct stat st;
        if (!fstatat(px_rootfd, ".wang-tmp", &st, AT_SYMLINK_NOFOLLOW) && S_ISLNK(st.st_mode)) return ELOOP;
        return errno;
    }
    int err = EEXIST;
    for (int i = 0; i < 128; ++i) {
        char leaf[NAME_MAX + 1], full[PATH_MAX];
        if (snprintf(leaf, sizeof(leaf), "%s-%ld-%llu", prefix, (long)getpid(),
                     (unsigned long long)++px_sequence) >= (int)sizeof(leaf) ||
            snprintf(full, sizeof(full), "%s/.wang-tmp/%s", !strcmp(px_root, "/") ? "" : px_root, leaf)
                     >= (int)sizeof(full)) { err = ENAMETOOLONG; break; }
        if (directory) err = mkdirat(base, leaf, 0700) ? errno : 0;
        else {
            int fd = openat(base, leaf, O_CREAT | O_EXCL | O_CLOEXEC | O_WRONLY | O_NOFOLLOW, 0600);
            err = fd < 0 ? errno : 0;
            if (fd >= 0) close(fd);
        }
        if (!err) { *result = px_string(full); break; }
        if (err != EEXIST) break;
    }
    close(base);
    return err;
}

static slot_t px_policy(int op, slot_t a) {
    const char *names[] = {"read", "write", "delete", "traverse"};
    if (op == T_SYS_FS_CAPS) {
        slot_t list = wang_list_new();
        for (int i = 0; i < 4; ++i) if (px_caps & (1 << i)) wang_list_push(list, px_string(names[i]));
        return t_sys_ok(list);
    }
    const char *name = px_text(a);
    if (!name) return px_error(EINVAL, "");
    int mask = !strcmp(name, "all") ? 15 : 0;
    for (int i = 0; i < 4; ++i) if (!strcmp(name, names[i])) mask = 1 << i;
    if (!mask) return px_error(EINVAL, name);
    if (op == T_SYS_FS_GRANT) px_caps |= mask;
    else px_caps &= ~mask;
    return t_sys_ok(0);
}

static int px_compare_plain(const void *a, const void *b) {
    return strcmp(*(const char *const *)a, *(const char *const *)b);
}

/* Immediate children only, sorted like Rust's `entries.sort()` on UTF-8. */
static int px_directory_immediate(PXPath p, slot_t *result) {
    int fd = openat(p.parent, p.leaf, px_dir_flags);
    if (fd < 0) return errno;
    DIR *dir = fdopendir(fd);
    if (!dir) { int err = errno; close(fd); return err; }
    PXNames names = {0};
    int error = 0;
    for (;;) {
        errno = 0;
        struct dirent *entry = readdir(dir);
        if (!entry) { error = errno; break; }
        const char *name = entry->d_name;
        if (!strcmp(name, ".") || !strcmp(name, "..")) continue;
        if (names.len == names.cap) {
            size_t cap = names.cap ? names.cap * 2 : 32;
            char **items = realloc(names.items, cap * sizeof(char *));
            if (!items) { error = ENOMEM; break; }
            names.items = items;
            names.cap = cap;
        }
        char *copy = strdup(name);
        if (!copy) { error = ENOMEM; break; }
        names.items[names.len++] = copy;
    }
    closedir(dir);
    if (!error) {
        if (names.len > 1) qsort(names.items, names.len, sizeof(char *), px_compare_plain);
        *result = wang_list_new();
        for (size_t i = 0; i < names.len; ++i) wang_list_push(*result, px_string(names.items[i]));
    }
    for (size_t i = 0; i < names.len; ++i) free(names.items[i]);
    free(names.items);
    return error;
}

static int px_required(int op) {
    switch (op) {
        case T_SYS_FS_READ_HEX_LIMITED:
        case T_SYS_FS_READ_TEXT: case T_SYS_FS_READ_BYTES: case T_SYS_FS_OPEN_READER:
        case T_SYS_FS_STAT: case T_SYS_FS_EXISTS: case T_FS_EXISTS: case 63: return PX_READ;
        case T_SYS_FS_WALK: case T_DIRECT_FS_LIST_DIR: return PX_WALK;
        case T_SYS_FS_REMOVE: case T_SYS_FS_REMOVE_ALL: return PX_DELETE;
        case T_SYS_FS_COPY: return PX_READ | PX_WRITE;
        case T_SYS_FS_NORMALIZE: case T_SYS_FS_JOIN: case T_SYS_FS_SET_ROOT:
        case T_SYS_OS_SET_CWD: return 0;
        default: return PX_WRITE;
    }
}

static int px_operate(int op, PXPath p, const char *full, slot_t a, slot_t b, slot_t *result) {
    struct stat st;
    int err = 0;
    switch (op) {
        case T_SYS_FS_NORMALIZE: case T_SYS_FS_JOIN:
            *result = px_string(full);
            break;
        case T_SYS_FS_SET_ROOT: case T_SYS_OS_SET_CWD: {
            int fd = openat(p.parent, p.leaf, px_dir_flags);
            if (fd < 0) return errno;
            if (op == T_SYS_FS_SET_ROOT) {
                if (px_streams) { close(fd); return EBUSY; }
                close(px_rootfd);
                px_rootfd = fd;
                strcpy(px_root, full);
                *result = px_string(full);
            } else {
                if (fchdir(fd)) err = errno;
                close(fd);
            }
            break;
        }
        case T_SYS_FS_READ_TEXT: case T_SYS_FS_READ_BYTES: case 63: {
            char *data;
            size_t n;
            err = px_read_all(p, &data, &n);
            if (err) break;
            if (op == T_SYS_FS_READ_BYTES) *result = t_sys_hex_enc((const unsigned char *)data, n);
            else if (op == T_SYS_FS_READ_TEXT && !bytes_valid_utf8((const unsigned char *)data, n)) err = EILSEQ;
            else *result = t_sys_str(data, n);
            free(data);
            break;
        }
        case T_SYS_FS_WRITE_TEXT: case T_SYS_FS_WRITE_BYTES:
        case T_SYS_FS_APPEND_TEXT: case T_SYS_FS_WRITE_TEXT_ATOMIC: {
            TWangStr *data = (TWangStr *)(intptr_t)b;
            if (!data) return EINVAL;
            if (op == T_SYS_FS_WRITE_BYTES) {
                char *raw = malloc(data->len / 2 + 1);
                if (!raw) return ENOMEM;
                if (t_sys_hex_dec(data->data, data->len, (unsigned char *)raw)) err = EINVAL;
                else err = px_store(p, op, raw, data->len / 2);
                free(raw);
            } else err = px_store(p, op, data->data, data->len);
            break;
        }
        case T_SYS_FS_OPEN_READER: case T_SYS_FS_OPEN_WRITER:
        case T_SYS_FS_OPEN_APPEND: case T_SYS_FS_LOCK:
            return px_open_stream(p, op, result);
        case T_SYS_FS_STAT: case T_SYS_FS_EXISTS: case T_FS_EXISTS:
            if (fstatat(p.parent, p.leaf, &st, AT_SYMLINK_NOFOLLOW)) {
                if (op == T_SYS_FS_STAT || errno != ENOENT) return errno;
                *result = t_json_bool(0);
            } else {
                if (S_ISLNK(st.st_mode) && (op != T_SYS_FS_STAT || b)) return ELOOP;
                *result = op == T_SYS_FS_STAT ? px_metadata(&st) : t_json_bool(1);
            }
            break;
        case T_SYS_FS_MKDIR: case T_SYS_FS_MKDIR_ALL:
            if (mkdirat(p.parent, p.leaf, 0777)) {
                if (op == T_SYS_FS_MKDIR || errno != EEXIST) return errno;
                if (fstatat(p.parent, p.leaf, &st, AT_SYMLINK_NOFOLLOW)) return errno;
                if (!S_ISDIR(st.st_mode)) return EEXIST;
            }
            break;
        case T_SYS_FS_REMOVE: case T_SYS_FS_REMOVE_ALL:
            if (!strcmp(p.leaf, ".")) return ELOOP;
            if (fstatat(p.parent, p.leaf, &st, AT_SYMLINK_NOFOLLOW)) return errno;
            if (S_ISDIR(st.st_mode) && op == T_SYS_FS_REMOVE_ALL) return px_directory(p, 1, result);
            if (unlinkat(p.parent, p.leaf, S_ISDIR(st.st_mode) ? AT_REMOVEDIR : 0)) return errno;
            break;
        case T_SYS_FS_RENAME: case T_SYS_FS_COPY: {
            char target[PATH_MAX];
            err = px_normalize(px_text(b), target);
            if (err) return err;
            PXPath dst;
            err = px_parent(target, &dst, 0, 0);
            if (err) return err;
            if (op == T_SYS_FS_RENAME) {
                if (renameat(p.parent, p.leaf, dst.parent, dst.leaf)) err = errno;
            } else {
                size_t n;
                char *buf;
                err = px_read_all(p, &buf, &n);
                if (!err) {
                    err = px_store(dst, T_SYS_FS_WRITE_TEXT, buf, n);
                    free(buf);
                    if (!err) *result = t_json_int(n);
                }
            }
            close(dst.parent);
            break;
        }
        case T_SYS_FS_WALK: return px_directory(p, 0, result);
        case T_DIRECT_FS_LIST_DIR: return px_directory_immediate(p, result);
        case T_SYS_FS_SYMLINK: {
            const char *target = px_text(a);
            if (!target) return EINVAL;
            if (symlinkat(target, p.parent, p.leaf)) err = errno;
            break;
        }
        default: return ENOSYS;
    }
    return err;
}

static slot_t px_fs_dispatch(int op, slot_t a, slot_t b, slot_t c) {
    if (op >= T_SYS_FS_GRANT && op <= T_SYS_FS_CAPS) return px_policy(op, a);
    if (op == T_SYS_FS_SEEK || op == T_SYS_FS_UNLOCK ||
        (op >= T_SYS_FS_READ_CHUNK && op <= T_SYS_FS_CLOSE)) return px_stream(op, a, b, c);
    if (op == T_DIRECT_FS_CANONICALIZE) {
        /* The VM's Fs.Canonicalize resolves the raw path without sandboxing. */
        const char *raw = px_text(a);
        char resolved[PATH_MAX];
        if (!raw) return t_sys_err("InvalidPath", "empty path", "");
        if (!realpath(raw, resolved)) return px_error(errno, raw);
        return t_sys_ok(px_string(resolved));
    }
    int int_op = (int)op;
    switch (int_op) {
        case T_DIRECT_FS_READ_TO_STRING: int_op = T_SYS_FS_READ_TEXT; break;
        case T_DIRECT_FS_WRITE_STRING: int_op = T_SYS_FS_WRITE_TEXT; break;
        case T_DIRECT_FS_REMOVE: int_op = T_SYS_FS_REMOVE_ALL; break;
        case T_DIRECT_FS_CREATE_DIR_ALL: int_op = T_SYS_FS_MKDIR_ALL; break;
        default: break;
    }
    int err = px_init();
    if (err) return px_error(err, "");
    if (int_op == T_SYS_FS_ROOT) return t_sys_ok(px_string(px_root));
    const char *path = px_text(int_op == T_SYS_FS_SYMLINK ? b : a);
    if (!path && int_op != T_SYS_FS_READ_HEX_LIMITED) return px_error(EINVAL, "");
    if (int_op == T_SYS_FS_IS_ABS) return t_sys_ok(t_json_bool(*path == '/'));
    int need = px_required(int_op);
    /* Direct Fs.Remove has no Sys capability gate in the VM; default native
     * capability starts without PX_DELETE, so authorize it under PX_WRITE. */
    if (op == T_DIRECT_FS_REMOVE) need = PX_WRITE;
    if ((px_caps & need) != need) return px_error(EACCES, path ? path : "");
    if (int_op == T_SYS_FS_READ_HEX_LIMITED) {
        if (b < 0 || b > 1048576)
            return t_sys_err("InvalidLimit", "file byte limit must be 0..1048576", path ? path : "");
        if (!path) return px_error(EINVAL, "");
        if (!(px_caps & PX_WALK)) return px_error(EACCES, path);
    }
    slot_t result = 0;
    if (int_op == T_SYS_FS_TEMP_DIR || int_op == T_SYS_FS_CREATE_TEMP) {
        err = px_temp(path, int_op == T_SYS_FS_TEMP_DIR, &result);
        return err ? px_error(err, path) : t_sys_ok(result);
    }
    char joined[PATH_MAX], full[PATH_MAX];
    if (int_op == T_SYS_FS_JOIN) {
        const char *suffix = px_text(b);
        if (!suffix) return px_error(EINVAL, path);
        if (*suffix == '/') path = suffix;
        else if (*suffix) {
            if (snprintf(joined, sizeof(joined), "%s%s%s", path, *path ? "/" : "", suffix) >= (int)sizeof(joined))
                return px_error(ENAMETOOLONG, path);
            path = joined;
        } else if (!*path) path = ".";
    }
    if (int_op == T_SYS_FS_SET_ROOT) {
        /* Align with VM builtins and Win32 TS_SET_ROOT: an explicit root change may
         * widen or move to any existing directory, not just shrink inside the old root.
         * The new root is pinned via a realpath-resolved O_NOFOLLOW directory fd, and
         * all subsequent relative operations stay confined to that new root. */
        char resolved[PATH_MAX];
        if (!realpath(path, resolved)) return px_error(errno, path);
        int rfd = open(resolved, px_dir_flags);
        if (rfd < 0) return px_error(errno, path);
        if (px_streams) { close(rfd); return px_error(EBUSY, path); }
        close(px_rootfd);
        px_rootfd = rfd;
        strcpy(px_root, resolved);
        return t_sys_ok(px_string(px_root));
    }
    err = px_normalize(path, full);
    if (err) return px_error(err, path);
    if (int_op == T_SYS_FS_READ_HEX_LIMITED && !strcmp(full, px_root)) return px_error(ELOOP, path);
    PXPath p;
    int allow_link = (int_op == T_SYS_FS_STAT && !b) || int_op == T_SYS_FS_REMOVE || int_op == T_SYS_FS_REMOVE_ALL;
    int mkdirs = int_op == T_SYS_FS_MKDIR_ALL || int_op == T_SYS_FS_WRITE_TEXT_ATOMIC;
    do { err = px_parent(full, &p, mkdirs, allow_link); }
    while (int_op == T_SYS_FS_READ_HEX_LIMITED && err == EINTR);
    if (!err) {
        if (int_op == T_SYS_FS_READ_HEX_LIMITED) {
            slot_t envelope = px_read_hex_limited(p, path, (size_t)b);
            close(p.parent);
            return envelope;
        }
        err = px_operate(int_op, p, full, a, b, &result);
        close(p.parent);
    } else if (err == ENOENT) {
        if (int_op == T_SYS_FS_EXISTS || int_op == T_FS_EXISTS) return t_sys_ok(t_json_bool(0));
        if (int_op == T_SYS_FS_NORMALIZE || int_op == T_SYS_FS_JOIN) return t_sys_ok(px_string(full));
    }
    return err ? px_error(err, path) : t_sys_ok(result);
}

slot_t wang_posix_fs(int64_t op, slot_t a, slot_t b, slot_t c) {
    pthread_mutex_lock(&px_fs_guard);
    slot_t envelope = px_fs_dispatch((int)op, a, b, c);
    pthread_mutex_unlock(&px_fs_guard);
    if (op >= T_DIRECT_FS_READ_TO_STRING && op <= T_DIRECT_FS_CANONICALIZE) {
        if (wang_json_as_bool(wang_json_get(envelope, px_string("ok"))))
            return wang_json_get(envelope, px_string("value"));
        static const char *names[] = {
            "read_to_string", "write_string", "remove", "create_dir_all",
            "list_dir", "", "canonicalize"
        };
        TWangStr *message = (TWangStr *)(intptr_t)wang_json_get(envelope, px_string("message"));
        TWangStr *path = (TWangStr *)(intptr_t)a;
        char buf[1200];
        const char *prefix = op == T_DIRECT_FS_READ_TO_STRING ? "[E_TRAP_IO_UNAVAILABLE] " : "";
        int n = snprintf(buf, sizeof(buf), "%sfs.%s(%s): %s", prefix,
                         names[op - T_DIRECT_FS_READ_TO_STRING],
                         path ? path->data : "", message ? message->data : "io error");
        if (n > 0) wang_fail(buf, n < (int)sizeof(buf) ? n : (int)sizeof(buf) - 1);
        return 0;
    }
    if (op != T_FS_EXISTS && op != 63) return envelope;
    if (!wang_json_as_bool(wang_json_get(envelope, px_string("ok")))) {
        if (op == T_FS_EXISTS) return 0;
        static const char error[] = "[E_TRAP_IO_UNAVAILABLE] fs: read_byte_buf failed";
        wang_fail(error, sizeof(error) - 1);
        return 0;
    }
    slot_t value = wang_json_get(envelope, px_string("value"));
    return op == T_FS_EXISTS ? wang_json_as_bool(value) : value;
}
