/* Preloaded into the daemon: times every file call on the project's own files and, while the
 * driver says so, makes them wait like a disk that hesitates.
 *   SLOW_SEE    logs only files below this directory
 *   SLOW_ROOT   and holds only those below this one
 *   SLOW_SPARE  but not those below this one, if it is given
 *   SLOW_GATE   a file of 16 bytes: the CLOCK_MONOTONIC time in ns until which calls wait, then
 *               1 = syncs only, 2 = also writes, renames, links, unlinks and creating files,
 *               3 = only opening and reading files of SLOW_FILES, 4 = these fail at once with EIO and nothing waits
 *   SLOW_FILES  the part of a path that 3 and 4 are for, such as /assets/; without it both do nothing
 *   SLOW_FILES_NOT  but not a path with this in it, such as .mp4
 *   SLOW_EVEN   every sync takes this many microseconds longer, for a disk that is as fast in every run
 *   SLOW_READ   every read below SLOW_ROOT takes this many microseconds longer; without it reads are not logged
 *   SLOW_LOG    one line for each call: op, thread, start in ns, time in us, path
 * Files are known by their real paths. With a link in SLOW_SEE or SLOW_ROOT no call would be held or logged, and the run would
 * look like one on a quick disk, so the program does not start then. */
#define _GNU_SOURCE
#include <dlfcn.h>
#include <errno.h>
#include <fcntl.h>
#include <stdarg.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/syscall.h>
#include <time.h>
#include <unistd.h>

static volatile unsigned long long *gate;
static int out = -1;
static char root[1024], see[1024], spare[1024];
static size_t root_len, see_len, spare_len;
static const char *files, *files_not;
static unsigned even, reads;

static void real_or_end(const char *name, const char *path) {
    char *whole = realpath(path, 0);
    if (whole && strcmp(whole, path)) {
        fprintf(stderr, "slow_disk.c: %s is %s, but its real path is %s: nothing would be held\n", name, path, whole);
        _exit(97);
    }
    free(whole);
}

__attribute__((constructor)) static void begin(void) {
    const char *r = getenv("SLOW_ROOT"), *g = getenv("SLOW_GATE"), *l = getenv("SLOW_LOG"), *e = getenv("SLOW_SEE");
    if (!r || !g || !l || !e) return;
    real_or_end("SLOW_ROOT", r);
    real_or_end("SLOW_SEE", e);
    snprintf(see, sizeof see, "%s", e);
    snprintf(root, sizeof root, "%s", r);
    root_len = strlen(root);
    if (getenv("SLOW_SPARE")) snprintf(spare, sizeof spare, "%s", getenv("SLOW_SPARE"));
    spare_len = strlen(spare);
    if (getenv("SLOW_EVEN")) even = atoi(getenv("SLOW_EVEN"));
    files = getenv("SLOW_FILES");
    files_not = getenv("SLOW_FILES_NOT");
    if (getenv("SLOW_READ")) reads = atoi(getenv("SLOW_READ"));
    int fd = open(g, O_RDONLY | O_CLOEXEC);
    void *p = fd < 0 ? MAP_FAILED : mmap(0, 16, PROT_READ, MAP_SHARED, fd, 0);
    if (p != MAP_FAILED) gate = p;
    if (fd >= 0) close(fd);
    out = open(l, O_WRONLY | O_CREAT | O_APPEND | O_CLOEXEC, 0600);
    see_len = strlen(see); /* last: from here on calls are looked at */
}

static unsigned long long now(void) {
    struct timespec t;
    clock_gettime(CLOCK_MONOTONIC, &t);
    return t.tv_sec * 1000000000ull + t.tv_nsec;
}

static int ours(const char *path) { return see_len && path && !strncmp(path, see, see_len); }

static int ours_fd(int fd, char *path, size_t n) {
    char link[64];
    if (!see_len) return 0;
    snprintf(link, sizeof link, "/proc/self/fd/%d", fd);
    ssize_t k = readlink(link, path, n - 1);
    if (k <= 0) return 0;
    path[k] = 0;
    return ours(path);
}

static unsigned long long wait_for(int level, const char *path) {
    unsigned long long from = now();
    if (strncmp(path, root, root_len) || (spare_len && !strncmp(path, spare, spare_len))) return from;
    while (gate && gate[1] < 3 && gate[1] >= (unsigned long long)level && now() < gate[0]) usleep(500);
    if (even && level == 1) usleep(even);
    return from;
}

static void told(const char *op, unsigned long long from, const char *path) {
    char line[1300];
    int n = snprintf(line, sizeof line, "%s %ld %llu %llu %s\n", op, (long)syscall(SYS_gettid), from, (now() - from) / 1000, path + see_len);
    if (out >= 0 && write(out, line, n) < 0) return;
}

static int in_files(const char *path) { return files && strstr(path, files) && !(files_not && strstr(path, files_not)); }

/* Whether such a call has to fail. One that has to wait has waited. */
static int held_read(const char *path) {
    if (!gate || gate[1] < 3 || strncmp(path, root, root_len) || !in_files(path)) return 0;
    while (gate[1] == 3 && now() < gate[0]) usleep(500);
    if (gate[1] != 4 || now() >= gate[0]) return 0;
    errno = EIO;
    return 1;
}

#define REAL(name) static __typeof__(&name) real; if (!real) real = (__typeof__(&name))dlsym(RTLD_NEXT, #name)
#define ON_FD(level, op, call) char path[1100]; if (!ours_fd(fd, path, sizeof path)) return call; \
    unsigned long long from = wait_for(level, path); __typeof__(call) got = call; told(op, from, path); return got
#define ON_PATH(level, op, path, call) if (!ours(path)) return call; \
    unsigned long long from = wait_for(level, path); __typeof__(call) got = call; told(op, from, path); return got

int fsync(int fd) { REAL(fsync); ON_FD(1, "sync", real(fd)); }
int fdatasync(int fd) { REAL(fdatasync); ON_FD(1, "sync", real(fd)); }
ssize_t write(int fd, const void *b, size_t n) { REAL(write); if (fd == out) return real(fd, b, n); ON_FD(2, "write", real(fd, b, n)); }
ssize_t pwrite(int fd, const void *b, size_t n, off_t at) { REAL(pwrite); ON_FD(2, "write", real(fd, b, n, at)); }
ssize_t pwrite64(int fd, const void *b, size_t n, off64_t at) { REAL(pwrite64); ON_FD(2, "write", real(fd, b, n, at)); }
/* A read of SLOW_FILES is held and told whether or not SLOW_READ is given. */
#define ON_READ(call) char path[1100]; \
    if (files && ours_fd(fd, path, sizeof path) && in_files(path)) { \
        unsigned long long at0 = now(); ssize_t k = held_read(path) ? -1 : call; int e = errno; told("read", at0, path); errno = e; return k; } \
    if (!reads || !ours_fd(fd, path, sizeof path) || strncmp(path, root, root_len)) return call; \
    unsigned long long from = now(); usleep(reads); ssize_t got = call; told("read", from, path); return got
ssize_t read(int fd, void *b, size_t n) { REAL(read); ON_READ(real(fd, b, n)); }
ssize_t pread(int fd, void *b, size_t n, off_t at) { REAL(pread); ON_READ(real(fd, b, n, at)); }
ssize_t pread64(int fd, void *b, size_t n, off64_t at) { REAL(pread64); ON_READ(real(fd, b, n, at)); }
int rename(const char *a, const char *b) { REAL(rename); ON_PATH(2, "rename", b, real(a, b)); }
int renameat(int x, const char *a, int y, const char *b) { REAL(renameat); ON_PATH(2, "rename", b, real(x, a, y, b)); }
int unlink(const char *a) { REAL(unlink); ON_PATH(2, "unlink", a, real(a)); }
int link(const char *a, const char *b) { REAL(link); ON_PATH(2, "link", b, real(a, b)); }
int open(const char *a, int flags, ...) {
    REAL(open);
    va_list v; va_start(v, flags); mode_t m = (flags & (O_CREAT | O_TMPFILE)) ? va_arg(v, mode_t) : 0; va_end(v);
    if (!(flags & O_CREAT)) { if (!ours(a)) return real(a, flags, m); unsigned long long f = now(); int g = held_read(a) ? -1 : real(a, flags, m); int e = errno; told("open", f, a); errno = e; return g; }
    ON_PATH(2, "create", a, real(a, flags, m));
}
int open64(const char *a, int flags, ...) {
    REAL(open64);
    va_list v; va_start(v, flags); mode_t m = (flags & (O_CREAT | O_TMPFILE)) ? va_arg(v, mode_t) : 0; va_end(v);
    if (!(flags & O_CREAT)) return real(a, flags, m);
    ON_PATH(2, "create", a, real(a, flags, m));
}
