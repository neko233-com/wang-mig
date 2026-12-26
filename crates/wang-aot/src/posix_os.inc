/* Process services that do not need a filesystem capability. Changing the
 * current directory is handled by the sandboxed filesystem dispatcher. */
extern char **environ;

static slot_t px_string(const char *s) {
    return t_sys_str(s, (int64_t)strlen(s));
}

#if defined(__APPLE__)
#include <sys/sysctl.h>
#include <sys/statvfs.h>
#elif defined(__linux__)
#include <dirent.h>
#include <sys/statvfs.h>
#endif

static void px_json_set(slot_t m, const char *key, slot_t value) {
    wang_json_set((int64_t)m, (slot_t)px_string(key), value);
}

static slot_t px_rt_platform(void) {
    slot_t m = (slot_t)wang_map_new();
#if defined(__APPLE__)
    const char *os = "macos";
#elif defined(__linux__)
    const char *os = "linux";
#else
    const char *os = "unknown";
#endif
#if defined(__aarch64__) || defined(__arm64__)
    const char *arch = "aarch64";
#elif defined(__x86_64__)
    const char *arch = "x86_64";
#else
    const char *arch = "unknown";
#endif
    px_json_set(m, "os", px_string(os));
    px_json_set(m, "arch", px_string(arch));
    px_json_set(m, "family", px_string("unix"));
    px_json_set(m, "endian", px_string("little"));
    px_json_set(m, "pointer_bits", t_json_int((int64_t)(sizeof(void *) * 8)));
#if defined(__APPLE__)
#if defined(__aarch64__)
    px_json_set(m, "target", px_string("aarch64-apple-darwin"));
#else
    px_json_set(m, "target", px_string("x86_64-apple-darwin"));
#endif
#elif defined(__linux__)
#if defined(__GLIBC__)
#define WANG_LINUX_LIBC "gnu"
#else
#define WANG_LINUX_LIBC "musl"
#endif
#if defined(__aarch64__)
    px_json_set(m, "target", px_string("aarch64-unknown-linux-" WANG_LINUX_LIBC));
#else
    px_json_set(m, "target", px_string("x86_64-unknown-linux-" WANG_LINUX_LIBC));
#endif
#else
    px_json_set(m, "target", px_string("unknown"));
#endif
    return m;
}

static slot_t px_rt_cpu(void) {
    slot_t m = (slot_t)wang_map_new();
    long n = sysconf(_SC_NPROCESSORS_ONLN);
    if (n < 1) n = 1;
    px_json_set(m, "logical_cores", t_json_int((int64_t)n));
#if defined(__aarch64__) || defined(__arm64__)
    px_json_set(m, "arch", px_string("aarch64"));
#elif defined(__x86_64__)
    px_json_set(m, "arch", px_string("x86_64"));
#else
    px_json_set(m, "arch", px_string("unknown"));
#endif
    char brand[256] = "unknown";
#if defined(__APPLE__)
    size_t size = sizeof(brand);
    if (sysctlbyname("machdep.cpu.brand_string", brand, &size, NULL, 0) == 0 && brand[0])
        brand[sizeof(brand) - 1] = 0;
#elif defined(__linux__)
    FILE *f = fopen("/proc/cpuinfo", "r");
    if (f) {
        char line[512];
        while (fgets(line, sizeof(line), f)) {
            if (strncmp(line, "model name", 10) == 0 ||
                strncmp(line, "Hardware", 8) == 0) {
                char *colon = strchr(line, ':');
                if (colon) {
                    char *v = colon + 1;
                    while (*v == ' ' || *v == '\t') ++v;
                    char *end = v + strlen(v);
                    while (end > v && (end[-1] == '\n' || end[-1] == '\r' || end[-1] == ' ')) --end;
                    *end = 0;
                    if (*v) {
                        strncpy(brand, v, sizeof(brand) - 1);
                        brand[sizeof(brand) - 1] = 0;
                        break;
                    }
                }
            }
        }
        fclose(f);
    }
#endif
    px_json_set(m, "brand", px_string(brand));
    slot_t features = wang_list_new();
#if defined(__x86_64__)
    wang_list_push(features, px_string("sse2"));
#endif
#if defined(__aarch64__) || defined(__arm64__)
    wang_list_push(features, px_string("neon"));
#endif
    px_json_set(m, "features", features);
    px_json_set(m, "simd_baseline", px_string("vector-baseline+runtime-dispatch"));
    return m;
}

static uint64_t px_read_u64_file(const char *path) {
    FILE *f = fopen(path, "r");
    if (!f) return 0;
    unsigned long long value = 0;
    if (fscanf(f, "%llu", &value) != 1) value = 0;
    fclose(f);
    return (uint64_t)value;
}

static slot_t px_rt_memory(void) {
    uint64_t total = 0, available = 0;
#if defined(__linux__)
    FILE *f = fopen("/proc/meminfo", "r");
    if (f) {
        char key[64];
        unsigned long long value = 0;
        while (fscanf(f, "%63s %llu %*s", key, &value) == 2) {
            if (strcmp(key, "MemTotal:") == 0) total = value * 1024ull;
            else if (strcmp(key, "MemAvailable:") == 0) available = value * 1024ull;
            else if (strcmp(key, "MemFree:") == 0 && available == 0) available = value * 1024ull;
        }
        fclose(f);
    }
#elif defined(__APPLE__)
    size_t size = sizeof(total);
    if (sysctlbyname("hw.memsize", &total, &size, NULL, 0) != 0) total = 0;
    long page = sysconf(_SC_PAGESIZE);
    if (page <= 0) page = 4096;
    FILE *p = popen("vm_stat 2>/dev/null", "r");
    if (p) {
        char line[256];
        uint64_t pages = 0;
        while (fgets(line, sizeof(line), p)) {
            unsigned long long value = 0;
            if (strncmp(line, "Pages free:", 11) == 0 ||
                strncmp(line, "Pages inactive:", 15) == 0 ||
                strncmp(line, "Pages speculative:", 18) == 0 ||
                strncmp(line, "Pages purgeable:", 16) == 0) {
                char *colon = strchr(line, ':');
                if (colon && sscanf(colon + 1, " %llu", &value) == 1) pages += value;
            }
        }
        pclose(p);
        available = pages * (uint64_t)page;
    }
#endif
    if (total == 0) {
        long pages = sysconf(_SC_PHYS_PAGES);
        long page = sysconf(_SC_PAGESIZE);
        if (pages > 0 && page > 0) total = (uint64_t)pages * (uint64_t)page;
    }
    if (available > total) available = total;
    slot_t m = (slot_t)wang_map_new();
    px_json_set(m, "total_bytes", t_json_int((int64_t)total));
    px_json_set(m, "available_bytes", t_json_int((int64_t)available));
    px_json_set(m, "used_bytes", t_json_int((int64_t)(total - available)));
    return m;
}

static slot_t px_rt_disks(void) {
    slot_t list = wang_list_new();
#if defined(__APPLE__) || defined(__linux__)
    FILE *p = popen("df -kP 2>/dev/null", "r");
    if (p) {
        char line[1024];
        int first = 1;
        while (fgets(line, sizeof(line), p)) {
            if (first) { first = 0; continue; }
            char source[256];
            unsigned long long blocks = 0, used = 0, avail = 0;
            int consumed = 0;
            if (sscanf(line, "%255s %llu %llu %llu %*s %n",
                       source, &blocks, &used, &avail, &consumed) < 4 || consumed <= 0)
                continue;
            char *mount = line + consumed;
            while (*mount == ' ' || *mount == '\t') ++mount;
            char *end = mount + strlen(mount);
            while (end > mount && (end[-1] == '\n' || end[-1] == '\r')) --end;
            *end = 0;
            if (!*mount || blocks == 0) continue;
            slot_t d = (slot_t)wang_map_new();
            px_json_set(d, "mount", px_string(mount));
            px_json_set(d, "source", px_string(source));
            px_json_set(d, "total_bytes", t_json_int((int64_t)(blocks * 1024ull)));
            px_json_set(d, "available_bytes", t_json_int((int64_t)(avail * 1024ull)));
            px_json_set(d, "used_bytes", t_json_int((int64_t)(blocks > avail ? (blocks - avail) * 1024ull : 0)));
            wang_list_push(list, d);
        }
        pclose(p);
    }
#endif
    return list;
}

static slot_t px_rt_gpus(void) {
    slot_t list = wang_list_new();
#if defined(__linux__)
    DIR *dir = opendir("/sys/class/drm");
    if (dir) {
        struct dirent *entry;
        while ((entry = readdir(dir)) != NULL) {
            if (strncmp(entry->d_name, "card", 4) != 0 || strchr(entry->d_name, '-')) continue;
            char path[512];
            snprintf(path, sizeof(path), "/sys/class/drm/%s/device/name", entry->d_name);
            FILE *f = fopen(path, "r");
            char name[256] = "";
            if (f) {
                if (!fgets(name, sizeof(name), f)) name[0] = 0;
                fclose(f);
            }
            char *end = name + strlen(name);
            while (end > name && (end[-1] == '\n' || end[-1] == '\r')) --end;
            *end = 0;
            if (!name[0]) snprintf(name, sizeof(name), "drm:%s", entry->d_name);
            slot_t g = (slot_t)wang_map_new();
            px_json_set(g, "name", px_string(name));
            px_json_set(g, "vendor", px_string(""));
            px_json_set(g, "backend", px_string("sysfs"));
            wang_list_push(list, g);
        }
        closedir(dir);
    }
#elif defined(__APPLE__)
    FILE *p = popen("system_profiler SPDisplaysDataType 2>/dev/null | sed -n 's/^[[:space:]]*Chipset Model: //p'", "r");
    if (p) {
        char line[512];
        while (fgets(line, sizeof(line), p)) {
            char *end = line + strlen(line);
            while (end > line && (end[-1] == '\n' || end[-1] == '\r')) --end;
            *end = 0;
            if (!line[0]) continue;
            slot_t g = (slot_t)wang_map_new();
            px_json_set(g, "name", px_string(line));
            px_json_set(g, "vendor", px_string(""));
            px_json_set(g, "backend", px_string("system_profiler"));
            wang_list_push(list, g);
        }
        pclose(p);
    }
#endif
    return list;
}

static slot_t px_rt_info(void) {
    slot_t m = (slot_t)wang_map_new();
    px_json_set(m, "version", px_string("1.0.4"));
    px_json_set(m, "language", px_string("wang/1.0.4"));
    px_json_set(m, "platform", px_rt_platform());
    px_json_set(m, "cpu", px_rt_cpu());
    px_json_set(m, "memory", px_rt_memory());
    px_json_set(m, "gpus", px_rt_gpus());
    px_json_set(m, "disks", px_rt_disks());
    return m;
}

slot_t wang_posix_os(int64_t op, slot_t a, slot_t b, slot_t c) {
    (void)c;
    TWangStr *str = (TWangStr *)(intptr_t)a;
    switch (op) {
        case T_SYS_OS_ENV: {
            if (!str || memchr(str->data, 0, str->len)) return t_sys_err("InvalidPath", "invalid variable name", "");
            const char *v = getenv(str->data);
            return t_sys_ok(px_string(v ? v : ""));
        }
        case T_SYS_OS_ENV_ALL: {
            slot_t list = wang_list_new();
            for (char **item = environ; item && *item; ++item) {
                const char *eq = strchr(*item, '=');
                if (!eq || eq == *item) continue;
                t_env_push_pair(list, t_sys_str(*item, (int64_t)(eq - *item)), px_string(eq + 1));
            }
            return t_sys_ok(list);
        }
        case T_SYS_OS_ARGS: return t_sys_ok(wang_os_args());
        case T_SYS_OS_CWD: {
            char *cwd = getcwd(NULL, 0);
            if (!cwd) return t_sys_err("IoError", "cannot read working directory", "");
            slot_t result = t_sys_ok(px_string(cwd));
            free(cwd);
            return result;
        }
        case T_SYS_OS_NOW_MS: case T_SYS_OS_MONOTONIC_MS: {
            struct timespec now;
            clockid_t clock = op == T_SYS_OS_NOW_MS ? CLOCK_REALTIME : CLOCK_MONOTONIC;
            if (clock_gettime(clock, &now) != 0) return t_sys_err("IoError", "cannot read clock", "");
            return t_sys_ok(t_json_int((int64_t)now.tv_sec * 1000 + now.tv_nsec / 1000000));
        }
        case T_SYS_OS_PLATFORM:
#if defined(__APPLE__)
            return t_sys_ok(px_string("macos"));
#elif defined(__linux__)
            return t_sys_ok(px_string("linux"));
#else
            return t_sys_err("Unsupported", "unknown operating system", "");
#endif
        case T_SYS_OS_LOCALE: {
            const char *locale = getenv("LC_ALL");
            if (!locale) locale = getenv("LC_MESSAGES");
            if (!locale) locale = getenv("LANG");
            return t_sys_ok(px_string(locale ? locale : "C"));
        }
        case T_SYS_OS_STDIO_WRITE: {
            TWangStr *data = (TWangStr *)(intptr_t)b;
            FILE *stream = str && !strcmp(str->data, "stderr") ? stderr : stdout;
            if (data && (fwrite(data->data, 1, data->len, stream) != data->len || fflush(stream)))
                return t_sys_err("IoError", "cannot write to stream", "");
            return t_sys_ok(0);
        }
        case T_SYS_OS_EXIT: exit((int)a);
        case 210: return px_string("1.0.4");
        case 211: return px_rt_platform();
        case 212: return px_rt_cpu();
        case 213: return px_rt_memory();
        case 214: return px_rt_disks();
        case 215: return px_rt_gpus();
        case 216: return px_rt_info();
        case T_DIRECT_OS_PLATFORM:
#if defined(__APPLE__)
            return px_string("macos");
#elif defined(__linux__)
            return px_string("linux");
#else
            wang_fail("[E_NATIVE_UNSUPPORTED] Os.Platform on this operating system",
                      sizeof("[E_NATIVE_UNSUPPORTED] Os.Platform on this operating system") - 1);
            return 0;
#endif
        case T_DIRECT_OS_GETENV: {
            if (!str || memchr(str->data, 0, str->len))
                return px_string("");
            const char *v = getenv(str->data);
            if (!v || !bytes_valid_utf8((const unsigned char *)v, (t_u64)strlen(v)))
                return px_string("");
            return px_string(v);
        }
        case T_DIRECT_FS_CWD: {
            char *cwd = getcwd(NULL, 0);
            if (!cwd) return px_string("");
            slot_t result = px_string(cwd);
            free(cwd);
            return result;
        }
        default: return t_sys_err("Unsupported", "unknown process operation", "");
    }
}
