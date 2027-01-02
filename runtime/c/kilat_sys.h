/* The functions of libc that the runtime uses, made of system calls. With them kilat.c needs no library at all. What
 * has nothing to do with the system is in kilat_libc.h.
 *
 * Nothing has to be found, mapped and connected before such a program runs, and nobody asks the processor for its
 * features, which stops a virtual machine dozens of times. So it starts about eight times faster than a program with
 * libc, and it runs on every Linux, whatever libc is installed there.
 *
 * The functions do what wear_rt.c, _host_native.c and _process_native.c need of them, not all that the C standard
 * asks for. Programs have a single thread. For x86-64 Linux only.
 *
 * Included before wear_rt.c. run.py also runs the tests of wear_rt.c with it.
 */
#ifndef WEAR_KILAT_SYS_H
#define WEAR_KILAT_SYS_H

#ifndef _GNU_SOURCE
#define _GNU_SOURCE 1
#endif

#include <dirent.h>
#include <elf.h>
#include <emmintrin.h>
#include <errno.h>
#include <fcntl.h>
#include <limits.h>
#include <poll.h>
#include <signal.h>
#include <stdarg.h>
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/ioctl.h>
#include <sys/mman.h>
#include <sys/prctl.h>
#include <sys/resource.h>
#include <sys/stat.h>
#include <sys/syscall.h>
#include <sys/types.h>
#include <sys/utsname.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>

/* wear_rt.c has an fmod of its own, and everything else of libm is missing. */
#define WR_TEST_FMOD 1

/* Where the headers of glibc and musl do not agree */
#if defined(__GLIBC__)
#define WRK_REQUEST unsigned long
#define WRK_RLIMIT __rlimit_resource_t
#else
#define WRK_REQUEST int
#define WRK_RLIMIT int
#endif

/* ----------------------------------------------------------- system calls */

static inline __attribute__((always_inline)) long wrk_call(long n, long a, long b, long c, long d, long e, long f) {
    register long r10 __asm__("r10") = d;
    register long r8 __asm__("r8") = e;
    register long r9 __asm__("r9") = f;
    long r;
    __asm__ volatile("syscall" : "=a"(r) : "a"(n), "D"(a), "S"(b), "d"(c), "r"(r10), "r"(r8), "r"(r9)
                     : "rcx", "r11", "memory");
    return r;
}

static int wrk_errno;
int *__errno_location(void) { return &wrk_errno; }

/* -1 and the reason in errno, as everybody expects it */
static inline __attribute__((always_inline)) long wrk_result(long r) {
    if ((unsigned long)r < -4095ul) return r;
    wrk_errno = (int)-r;
    return -1;
}
#define WRK_SYS(...) WRK_SYS6(__VA_ARGS__, 0, 0, 0, 0, 0, 0)
#define WRK_SYS6(n, a, b, c, d, e, f, ...) \
    wrk_result(wrk_call(n, (long)(a), (long)(b), (long)(c), (long)(d), (long)(e), (long)(f)))

/* ------------------------------------ what does not depend on the system */

static void *wrk_map(size_t size) {
    void *p = mmap(NULL, size, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
    return p == MAP_FAILED ? NULL : p;
}
static void wrk_unmap(void *p, size_t size) { munmap(p, size); }
/* Moves the pages to another address instead of copying what they hold. */
static void *wrk_grow(void *p, size_t size, size_t to) {
    void *q = mremap(p, size, to, MREMAP_MAYMOVE);
    return q == MAP_FAILED ? NULL : q;
}
#define WRK_LOCK ((void)0) /* there is only one thread */
#define WRK_UNLOCK ((void)0)
#define WRK_LONG long

#include "kilat_libc.h"

/* ----------------------------------------------------------------- files */

ssize_t read(int fd, void *data, size_t n) { return WRK_SYS(SYS_read, fd, data, n); }
ssize_t write(int fd, const void *data, size_t n) { return WRK_SYS(SYS_write, fd, data, n); }
ssize_t pread(int fd, void *data, size_t n, off_t at) { return WRK_SYS(SYS_pread64, fd, data, n, at); }
ssize_t pwrite(int fd, const void *data, size_t n, off_t at) { return WRK_SYS(SYS_pwrite64, fd, data, n, at); }
int open(const char *path, int flags, ...) {
    va_list args;
    va_start(args, flags);
    int mode = flags & O_CREAT ? va_arg(args, int) : 0;
    va_end(args);
    return (int)WRK_SYS(SYS_open, path, flags, mode);
}
int close(int fd) { return (int)WRK_SYS(SYS_close, fd); }
int fcntl(int fd, int what, ...) {
    va_list args;
    va_start(args, what);
    long x = va_arg(args, long);
    va_end(args);
    return (int)WRK_SYS(SYS_fcntl, fd, what, x);
}
int ioctl(int fd, WRK_REQUEST what, ...) {
    va_list args;
    va_start(args, what);
    void *p = va_arg(args, void *);
    va_end(args);
    return (int)WRK_SYS(SYS_ioctl, fd, what, p);
}
int isatty(int fd) {
    char settings[64];
    return wrk_result(wrk_call(SYS_ioctl, fd, TCGETS, (long)settings, 0, 0, 0)) == 0;
}
int poll(struct pollfd *fds, nfds_t n, int ms) { return (int)WRK_SYS(SYS_poll, fds, n, ms); }
int pipe(int fds[2]) { return (int)WRK_SYS(SYS_pipe, fds); }
int dup2(int from, int to) { return (int)WRK_SYS(SYS_dup2, from, to); }
int ftruncate(int fd, off_t size) { return (int)WRK_SYS(SYS_ftruncate, fd, size); }
int memfd_create(const char *name, unsigned flags) { return (int)WRK_SYS(SYS_memfd_create, name, flags); }
int fflush(FILE *f) { return (void)f, 0; } /* nobody writes through it */

int stat(const char *restrict path, struct stat *restrict s) { return (int)WRK_SYS(SYS_stat, path, s); }
int lstat(const char *restrict path, struct stat *restrict s) { return (int)WRK_SYS(SYS_lstat, path, s); }
int fstat(int fd, struct stat *s) { return (int)WRK_SYS(SYS_fstat, fd, s); }
int access(const char *path, int mode) { return (int)WRK_SYS(SYS_access, path, mode); }
int unlink(const char *path) { return (int)WRK_SYS(SYS_unlink, path); }
int mkdir(const char *path, mode_t mode) { return (int)WRK_SYS(SYS_mkdir, path, mode); }
int rmdir(const char *path) { return (int)WRK_SYS(SYS_rmdir, path); }
int chdir(const char *path) { return (int)WRK_SYS(SYS_chdir, path); }
int rename(const char *from, const char *to) { return (int)WRK_SYS(SYS_rename, from, to); }
int symlink(const char *target, const char *path) { return (int)WRK_SYS(SYS_symlink, target, path); }
int chmod(const char *path, mode_t mode) { return (int)WRK_SYS(SYS_chmod, path, mode); }
int utimensat(int folder, const char *path, const struct timespec times[2], int flags) {
    return (int)WRK_SYS(SYS_utimensat, folder, path, times, flags);
}
ssize_t readlink(const char *restrict path, char *restrict text, size_t size) {
    return WRK_SYS(SYS_readlink, path, text, size);
}

/* The system writes entries in the layout of `struct dirent`. */
struct __dirstream { int fd; size_t at, len; _Alignas(8) char entries[32768]; };
DIR *opendir(const char *path) {
    int fd = open(path, O_RDONLY | O_DIRECTORY | O_CLOEXEC);
    if (fd < 0) return NULL;
    DIR *d = (DIR *)malloc(sizeof(DIR));
    if (!d) {
        close(fd);
        return NULL;
    }
    d->fd = fd;
    d->at = d->len = 0;
    return d;
}
struct dirent *readdir(DIR *d) {
    if (d->at == d->len) {
        long n = WRK_SYS(SYS_getdents64, d->fd, d->entries, sizeof d->entries);
        if (n <= 0) return NULL;
        d->at = 0;
        d->len = (size_t)n;
    }
    struct dirent *e = (struct dirent *)(void *)(d->entries + d->at);
    d->at += e->d_reclen;
    return e;
}
int closedir(DIR *d) {
    int r = close(d->fd);
    free(d);
    return r;
}

static char *wrk_copy_text(const char *text) {
    size_t n = strlen(text) + 1;
    char *p = (char *)malloc(n);
    return p ? (char *)memcpy(p, text, n) : NULL;
}
/* Without a buffer the result is a new block. */
char *getcwd(char *out, size_t size) {
    char path[PATH_MAX];
    if (WRK_SYS(SYS_getcwd, path, sizeof path) < 0) return NULL;
    if (path[0] != '/') { /* not reachable from the root of this process */
        errno = ENOENT;
        return NULL;
    }
    if (!out) return wrk_copy_text(path);
    if (strlen(path) >= size) {
        errno = ERANGE;
        return NULL;
    }
    return (char *)memcpy(out, path, strlen(path) + 1);
}
/* Follows all links, part after part. `done` is the result so far, "" for the root. */
char *realpath(const char *restrict path, char *restrict out) {
    char done[PATH_MAX] = "", rest[2 * PATH_MAX + 2], link[PATH_MAX + 1];
    size_t n = 0;
    if (!*path || strlen(path) >= PATH_MAX) {
        errno = *path ? ENAMETOOLONG : ENOENT;
        return NULL;
    }
    memcpy(rest, path, strlen(path) + 1);
    if (*path != '/') {
        if (!getcwd(done, sizeof done)) return NULL;
        n = strlen(done);
        if (n == 1) n = 0;
    }
    int links = 0;
    for (const char *p = rest;;) {
        while (*p == '/') p++;
        if (!*p) break;
        const char *end = p;
        while (*end && *end != '/') end++;
        size_t k = (size_t)(end - p), before = n;
        if (k == 1 && *p == '.') {
        } else if (k == 2 && p[0] == '.' && p[1] == '.') {
            while (n && done[--n] != '/') {}
        } else {
            if (n + k + 2 > sizeof done) {
                errno = ENAMETOOLONG;
                return NULL;
            }
            done[n++] = '/';
            memcpy(done + n, p, k);
            n += k;
            done[n] = 0;
            ssize_t to = readlink(done, link, PATH_MAX);
            if (to >= 0) {
                size_t left = strlen(end);
                if (++links > 40 || (size_t)to + left >= PATH_MAX) {
                    errno = links > 40 ? ELOOP : ENAMETOOLONG;
                    return NULL;
                }
                memmove(rest + to, end, left + 1);
                memcpy(rest, link, (size_t)to);
                n = *link == '/' ? 0 : before;
                p = rest;
                continue;
            }
            if (errno != EINVAL) return NULL; /* that is: it exists, but it is no link */
            struct stat s;
            if (*end && (stat(done, &s) != 0 || !S_ISDIR(s.st_mode))) {
                errno = ENOTDIR;
                return NULL;
            }
        }
        p = end;
    }
    if (!n) done[n++] = '/';
    done[n] = 0;
    return out ? (char *)memcpy(out, done, n + 1) : wrk_copy_text(done);
}

/* -------------------------------------------- the process and its world */

char **environ;
static char **wrk_first_environ;

static char **wrk_env_find(const char *name, size_t n) {
    for (char **p = environ; p && *p; p++)
        if (!memcmp(*p, name, n < strlen(*p) ? n : strlen(*p)) && strlen(*p) > n && (*p)[n] == '=') return p;
    return NULL;
}
char *getenv(const char *name) {
    size_t n = strlen(name);
    char **p = wrk_env_find(name, n);
    return p ? *p + n + 1 : NULL;
}
static bool wrk_env_name(const char *name) {
    if (*name && !strchr(name, '=')) return true;
    errno = EINVAL;
    return false;
}
int setenv(const char *name, const char *value, int replace) {
    static char **own; /* the block of `environ` once it is ours */
    if (!wrk_env_name(name)) return -1;
    size_t n = strlen(name), v = strlen(value) + 1, count = 0;
    char **p = wrk_env_find(name, n);
    if (p && !replace) return 0;
    char *text = (char *)malloc(n + 1 + v);
    if (!text) return -1;
    memcpy(text, name, n);
    text[n] = '=';
    memcpy(text + n + 1, value, v);
    if (!p) {
        while (environ && environ[count]) count++;
        char **more = (char **)realloc(environ == own ? own : NULL, (count + 2) * sizeof *more);
        if (!more) return -1;
        if (environ != own) memcpy(more, environ, count * sizeof *more);
        environ = own = more;
        p = environ + count;
        p[1] = NULL;
    }
    *p = text; /* the old text stays: somebody may have asked for it */
    return 0;
}
int unsetenv(const char *name) {
    if (!wrk_env_name(name)) return -1;
    for (char **p; (p = wrk_env_find(name, strlen(name)));)
        do p[0] = p[1];
        while (*p++);
    return 0;
}

pid_t getpid(void) { return (pid_t)WRK_SYS(SYS_getpid, 0); }
pid_t getppid(void) { return (pid_t)WRK_SYS(SYS_getppid, 0); }
int uname(struct utsname *u) { return (int)WRK_SYS(SYS_uname, u); }
int getrlimit(WRK_RLIMIT what, struct rlimit *r) { return (int)WRK_SYS(SYS_getrlimit, what, r); }
int setrlimit(WRK_RLIMIT what, const struct rlimit *r) { return (int)WRK_SYS(SYS_setrlimit, what, r); }
int prctl(int what, ...) {
    va_list args;
    va_start(args, what);
    long x = va_arg(args, long);
    va_end(args);
    return (int)WRK_SYS(SYS_prctl, what, x);
}
void *mmap(void *at, size_t size, int access, int flags, int fd, off_t offset) {
    return (void *)WRK_SYS(SYS_mmap, at, size, access, flags, fd, offset);
}
int munmap(void *p, size_t size) { return (int)WRK_SYS(SYS_munmap, p, size); }
void *mremap(void *p, size_t size, size_t to, int flags, ...) {
    return (void *)WRK_SYS(SYS_mremap, p, size, to, flags);
}

/* Only the number of processors: those in the list of ranges that the system shows, or else those this process may
 * use. */
long sysconf(int what) {
    char text[256];
    unsigned long allowed[128];
    long n = 0;
    if (what != _SC_NPROCESSORS_ONLN) {
        errno = EINVAL;
        return -1;
    }
    int fd = open("/sys/devices/system/cpu/online", O_RDONLY | O_CLOEXEC);
    ssize_t len = fd >= 0 ? read(fd, text, sizeof text - 1) : 0;
    if (fd >= 0) close(fd);
    text[len > 0 ? len : 0] = 0;
    for (const char *p = text; *p >= '0' && *p <= '9'; p += *p == ',') {
        long range[2] = {0, 0};
        for (int i = 0; i < 2; i++) {
            for (; *p >= '0' && *p <= '9'; p++) range[i] = range[i] * 10 + *p - '0';
            if (*p == '-') p++;
            else if (!i) {
                range[1] = range[0];
                break;
            }
        }
        n += range[1] - range[0] + 1;
    }
    if (n > 0) return n;
    len = WRK_SYS(SYS_sched_getaffinity, 0, sizeof allowed, allowed);
    for (ssize_t i = 0; i < len / 8; i++)
        for (; allowed[i]; allowed[i] &= allowed[i] - 1) n++;
    return n;
}

/* The system tells the time through code that it puts into every process, which is much faster than a call. The vector
 * behind the environment says where that is. */
typedef int (*wrk_clock_fn)(clockid_t, struct timespec *);
static wrk_clock_fn wrk_clock_find(void) {
    char **p = wrk_first_environ;
    while (*p) p++;
    const unsigned long *aux = (const unsigned long *)(const void *)(p + 1);
    while (aux[0] != AT_SYSINFO_EHDR)
        if (*aux == AT_NULL) return NULL;
        else aux += 2;
    const char *image = (const char *)aux[1];
    const Elf64_Ehdr *head = (const Elf64_Ehdr *)(const void *)image;
    const Elf64_Phdr *part = (const Elf64_Phdr *)(const void *)(image + head->e_phoff);
    const Elf64_Dyn *dyn = NULL;
    const char *base = NULL; /* where address 0 of the image is */
    for (int i = 0; i < head->e_phnum; i++) {
        if (part[i].p_type == PT_LOAD && !base) base = image + part[i].p_offset - part[i].p_vaddr;
        if (part[i].p_type == PT_DYNAMIC) dyn = (const Elf64_Dyn *)(const void *)(image + part[i].p_offset);
    }
    const Elf64_Sym *syms = NULL;
    const char *names = NULL;
    const uint32_t *hash = NULL;
    for (; base && dyn && dyn->d_tag != DT_NULL; dyn++) {
        const void *at = base + dyn->d_un.d_ptr;
        if (dyn->d_tag == DT_SYMTAB) syms = (const Elf64_Sym *)at;
        if (dyn->d_tag == DT_STRTAB) names = (const char *)at;
        if (dyn->d_tag == DT_HASH) hash = (const uint32_t *)at;
    }
    if (!syms || !names) return NULL;
    /* Without the table that says how many there are, the names come right behind the symbols. */
    size_t count = hash ? hash[1] : (size_t)(names - (const char *)syms) / sizeof *syms;
    for (size_t i = 0; i < count; i++)
        if (syms[i].st_shndx != SHN_UNDEF && !strcmp(names + syms[i].st_name, "__vdso_clock_gettime"))
            return (wrk_clock_fn)(uintptr_t)(base + syms[i].st_value);
    return NULL;
}
int clock_gettime(clockid_t id, struct timespec *t) {
    static wrk_clock_fn fast;
    static bool known;
    if (!known) {
        fast = wrk_clock_find();
        known = true;
    }
    return (int)(fast ? wrk_result(fast(id, t)) : WRK_SYS(SYS_clock_gettime, id, t));
}
int nanosleep(const struct timespec *t, struct timespec *left) { return (int)WRK_SYS(SYS_nanosleep, t, left); }

/* Only for the case that there are no files without a name. */
int mkstemp(char *path) {
    char *end = path + strlen(path) - 6;
    for (int tries = 0; tries < 100; tries++) {
        uint64_t r = 0;
        int fd = open("/dev/urandom", O_RDONLY | O_CLOEXEC);
        if (fd < 0 || read(fd, &r, sizeof r) != (ssize_t)sizeof r) r = (uint64_t)getpid() * 1000003 + (uint64_t)tries;
        if (fd >= 0) close(fd);
        for (int i = 0; i < 6; i++, r /= 26) end[i] = (char)('a' + r % 26);
        fd = open(path, O_RDWR | O_CREAT | O_EXCL, 0600);
        if (fd >= 0 || errno != EEXIST) return fd;
    }
    return -1;
}

/* ----------------------------------------------------- signals, processes */

/* What the system calls after a handler */
__asm__(".text\n.type wrk_restore, @function\nwrk_restore:\n\tmov $15, %eax\n\tsyscall\n");
void wrk_restore(void) __attribute__((visibility("hidden")));

/* The layout of the system */
typedef struct { void (*handler)(int); unsigned long flags; void (*restore)(void); unsigned long mask; } wrk_action;

int sigaction(int sig, const struct sigaction *restrict to, struct sigaction *restrict old) {
    wrk_action a = {0}, b = {0};
    if (to) {
        a.handler = to->sa_handler;
        a.flags = (unsigned long)to->sa_flags | 0x04000000; /* with `restore` */
        a.restore = wrk_restore;
        memcpy(&a.mask, &to->sa_mask, sizeof a.mask);
    }
    if (WRK_SYS(SYS_rt_sigaction, sig, to ? &a : NULL, old ? &b : NULL, sizeof a.mask) < 0) return -1;
    if (old) {
        memset(old, 0, sizeof *old);
        old->sa_handler = b.handler;
        old->sa_flags = (int)(b.flags & ~0x04000000ul);
        memcpy(&old->sa_mask, &b.mask, sizeof b.mask);
    }
    return 0;
}
int sigemptyset(sigset_t *set) {
    memset(set, 0, sizeof *set);
    return 0;
}
void (*signal(int sig, void (*handler)(int)))(int) {
    struct sigaction to = {.sa_handler = handler, .sa_flags = SA_RESTART}, old;
    return sigaction(sig, &to, &old) == 0 ? old.sa_handler : SIG_ERR;
}
int sigaltstack(const stack_t *restrict to, stack_t *restrict old) { return (int)WRK_SYS(SYS_sigaltstack, to, old); }
int kill(pid_t pid, int sig) { return (int)WRK_SYS(SYS_kill, pid, sig); }

pid_t fork(void) { return (pid_t)WRK_SYS(SYS_fork, 0); }
pid_t waitpid(pid_t pid, int *status, int flags) { return (pid_t)WRK_SYS(SYS_wait4, pid, status, flags, 0); }

static void wrk_exec(const char *path, char *const args[]) {
    WRK_SYS(SYS_execve, path, args, environ);
    if (errno != ENOEXEC) return;
    /* A script without a first line that names its interpreter */
    size_t n = 0;
    while (args[n]) n++;
    const char *more[n + 3];
    more[0] = "/bin/sh";
    more[1] = path;
    more[2] = NULL;
    for (size_t i = 1; i < n + !n; i++) {
        more[i + 1] = args[i];
        more[i + 2] = NULL;
    }
    WRK_SYS(SYS_execve, more[0], more, environ);
    errno = ENOEXEC;
}
int execvp(const char *file, char *const args[]) {
    char path[PATH_MAX + 256];
    size_t n = strlen(file);
    bool denied = false;
    if (!n || n > 255 || strchr(file, '/')) {
        if (n) wrk_exec(file, args);
        else errno = ENOENT;
        return -1;
    }
    const char *folders = getenv("PATH");
    if (!folders) folders = "/bin:/usr/bin";
    for (const char *p = folders;; p++) {
        const char *end = p;
        while (*end && *end != ':') end++;
        size_t k = (size_t)(end - p);
        if (k < PATH_MAX) {
            memcpy(path, p, k);
            if (k) path[k++] = '/'; /* an empty one is the current folder */
            memcpy(path + k, file, n + 1);
            wrk_exec(path, args);
            if (errno == EACCES) denied = true;
            else if (errno != ENOENT && errno != ENOTDIR && errno != ESTALE && errno != ENODEV && errno != ETIMEDOUT)
                return -1;
        }
        p = end;
        if (!*p) break;
    }
    errno = denied ? EACCES : ENOENT;
    return -1;
}

void _exit(int code) {
    for (;;) wrk_call(SYS_exit_group, code, 0, 0, 0, 0, 0);
}

/* ----------------------------------------------------------------- start */

/* The system leaves the number of arguments, the arguments and the environment on the stack. */
__asm__(".text\n.globl _start\n.type _start, @function\n_start:\n"
        "\txor %ebp, %ebp\n\tmov %rsp, %rdi\n\tand $-16, %rsp\n\tcall wrk_begin\n");

int main(int argc, char **argv);
_Noreturn void wrk_begin(long *stack) __attribute__((used, visibility("hidden")));
_Noreturn void wrk_begin(long *stack) {
    int argc = (int)stack[0];
    char **argv = (char **)(void *)(stack + 1);
    environ = wrk_first_environ = argv + argc + 1;
    exit(main(argc, argv));
}

#endif /* WEAR_KILAT_SYS_H */
