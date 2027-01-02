/* Calls the functions of kilat_sys.h in all kinds of ways and prints what they return. run.py builds this twice, with
 * libc and with kilat_sys.h in its place (-include), runs both in a new folder, and compares what they print.
 *
 * Lines are only written by `say`, so they come in the right order from all processes.
 */
#define _GNU_SOURCE 1
#include <dirent.h>
#include <errno.h>
#include <fcntl.h>
#include <poll.h>
#include <signal.h>
#include <stdarg.h>
#include <stdbool.h>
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
#include <sys/utsname.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>

extern char **environ;

#if defined(WEAR_KILAT_SYS_H)
#define clock_by_call(id, t) WRK_SYS(SYS_clock_gettime, id, t)
/* The runtime does without these two. */
int strncmp(const char *a, const char *b, size_t n) {
    for (; n && *a && *a == *b; n--) a++, b++;
    return n ? (unsigned char)*a - (unsigned char)*b : 0;
}
char *strcpy(char *restrict to, const char *restrict from) { return (char *)memcpy(to, from, strlen(from) + 1); }
#else
#define clock_by_call(id, t) syscall(SYS_clock_gettime, id, t)
#endif

static void say(const char *what, const char *text, long long x) {
    char line[6000];
    int n = snprintf(line, sizeof line, "%s: %s %lld\n", what, text ? text : "(none)", x);
    for (int at = 0; at < n;) at += (int)write(1, line + at, (size_t)(n - at));
}
/* The result of a call, with the reason when it failed */
static void result(const char *what, long long r) {
    int e = errno;
    say(what, r == -1 ? "failed" : "", r == -1 ? e : r);
}
static void check(const char *what, bool ok) { say(what, ok ? "ok" : "WRONG", 0); }

static uint64_t seed = 88172645463325252ull;
static uint64_t rnd(void) {
    seed ^= seed << 13;
    seed ^= seed >> 7;
    seed ^= seed << 17;
    return seed;
}
static size_t below(size_t n) { return (size_t)(rnd() % n); }

/* ---- bytes */

static unsigned char a[9000], b[9000], want[9000];

static bool plain_same(const unsigned char *x, const unsigned char *y, size_t n) {
    for (size_t i = 0; i < n; i++)
        if (x[i] != y[i]) return false;
    return true;
}
static void move_one(size_t to, size_t from, size_t n, bool copy, bool *ok) {
    for (size_t i = 0; i < sizeof a; i++) b[i] = want[i] = a[i];
    for (size_t i = 0; i < n; i++) want[to + i] = a[from + i];
    void *r = copy ? memcpy(b + to, a + from, n) : memmove(b + to, b + from, n);
    if (r != b + to || !plain_same(b, want, sizeof b)) *ok = false;
}
static void test_bytes(void) {
    static const size_t big[] = {511, 512, 1000, 2047, 2048, 2049, 2100, 3000, 4096, 4111};
    bool ok = true;
    for (size_t i = 0; i < sizeof a; i++) a[i] = (unsigned char)rnd();
    for (size_t n = 0; n < 300; n++)
        for (int k = 0; k < 12; k++) move_one(below(40), below(40), n, false, &ok);
    for (size_t i = 0; i < 10; i++)
        for (int k = 0; k < 300; k++) {
            size_t from = below(4000), to = k % 3 ? from + below(200) : below(4000);
            move_one(to, from, big[i], false, &ok);
            move_one(from, to, big[i], false, &ok);
        }
    check("memmove", ok);
    ok = true;
    for (size_t n = 0; n < 300; n++)
        for (size_t to = 64; to < 84; to += 3) move_one(to, below(40), n, true, &ok);
    for (size_t i = 0; i < 10; i++)
        for (size_t to = 64; to < 84; to++) move_one(to, 4500 + below(40), big[i], true, &ok);
    check("memcpy", ok);
    ok = true;
    for (size_t n = 0; n < 4200; n += n < 300 ? 1 : 97)
        for (size_t to = 64; to < 84; to++) {
            int c = (int)rnd();
            for (size_t i = 0; i < sizeof b; i++) b[i] = want[i] = a[i];
            for (size_t i = 0; i < n; i++) want[to + i] = (unsigned char)c;
            if (memset(b + to, c, n) != b + to || !plain_same(b, want, sizeof b)) ok = false;
        }
    check("memset", ok);
    ok = true;
    for (size_t n = 0; n < 300; n++)
        for (int k = 0; k < 30; k++) {
            size_t x = below(40), y = below(40), at = n ? below(n) : 0;
            for (size_t i = 0; i < n; i++) want[y + i] = b[x + i] = (unsigned char)(rnd() & 127);
            ok = ok && memcmp(b + x, want + y, n) == 0;
            if (!n) continue;
            want[y + at] ^= 128; /* as unsigned numbers */
            ok = ok && memcmp(b + x, want + y, n) < 0 && memcmp(want + y, b + x, n) > 0;
            for (size_t i = at + 1; i < n; i++) want[y + i] = (unsigned char)rnd();
            ok = ok && memcmp(b + x, want + y, n) < 0 && memcmp(want + y, b + x, n) > 0;
        }
    check("memcmp", ok);
    ok = true;
    /* At the end of readable memory */
    unsigned char *page = (unsigned char *)mmap(NULL, 8192, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
    result("munmap", munmap(page + 4096, 4096));
    for (size_t n = 0; n < 300; n++)
        for (int k = 0; k < 20; k++) {
            unsigned char *s = k & 1 ? page + 4096 - n : page + below(100);
            memset(page, 1, 4096);
            ok = ok && memchr(s, 200, n) == NULL && memchr(s, 1, n) == (n ? s : NULL);
            if (!n) continue;
            size_t at = below(n), other = below(n);
            s[at] = s[other] = 200;
            ok = ok && memchr(s, 200, n) == s + (at < other ? at : other);
            ok = ok && memchr(s, 200 - 256, n) == memchr(s, 200, n);
            if (s > page) s[-1] = 200;
            ok = ok && memchr(s, 200, n) == s + (at < other ? at : other);
            s[n - 1] = 0;
            s[at] = 0;
            ok = ok && strlen((char *)s) == at && strlen((char *)s + n - 1) == 0;
        }
    check("memchr, strlen", ok);
    check("strcmp", strcmp("a", "b") < 0 && strcmp("b", "a") > 0 && strcmp("", "") == 0 && strcmp("\xff", "a") > 0 &&
                        strcmp("ab", "a") > 0);
    say("strchr", strchr("abcabc", 'c'), 0);
    say("strchr", strchr("abcabc", 'x'), strchr("abc", 0) != NULL);
}

/* ---- memory */

/* Small blocks are filled completely, big ones at both ends and in the middle. */
static void fill_block(unsigned char *p, size_t n, unsigned char tag) {
    p[0] = p[n - 1] = p[n / 2] = tag;
    if (n <= 600) memset(p, tag, n);
}
/* Are the first `kept` bytes of a block that had n bytes still there? */
static bool block_kept(const unsigned char *p, size_t n, size_t kept, unsigned char tag) {
    bool ok = p[0] == tag && (n / 2 >= kept || p[n / 2] == tag) && (n > kept || p[n - 1] == tag);
    for (size_t i = 0; n <= 600 && i < kept; i++) ok = ok && p[i] == tag;
    return ok;
}

static void test_memory(void) {
    enum { N = 400 };
    static struct { unsigned char *p; size_t n; unsigned char tag; } live[N];
    bool ok = true;
    for (int step = 0; step < 60000; step++) {
        size_t i = below(N), n = step % 7 ? below(6000) : step % 77 ? below(200000) : below(3000000);
        unsigned char *p = live[i].p;
        if (p && !block_kept(p, live[i].n, live[i].n, live[i].tag)) ok = false;
        n++;
        if (p && below(3)) {
            free(p);
            live[i].p = NULL;
            continue;
        }
        unsigned char *q = (unsigned char *)realloc(p, n);
        if (!q || (uintptr_t)q % 16) ok = false;
        size_t kept = !p ? 0 : n < live[i].n ? n : live[i].n;
        if (kept && !block_kept(q, live[i].n, kept, live[i].tag)) ok = false;
        live[i].p = q;
        live[i].n = n;
        live[i].tag = (unsigned char)step;
        fill_block(q, n, (unsigned char)step);
    }
    for (int i = 0; i < N; i++) free(live[i].p);
    free(NULL);
    check("heap", ok);
    unsigned char *z = (unsigned char *)calloc(1000, 300);
    for (int i = 0; i < 300000; i++) ok = ok && !z[i];
    free(z);
    check("calloc", ok);
    /* `volatile`, or the compiler decides that these work */
    volatile size_t most = SIZE_MAX;
    void *volatile no = malloc(most / 2);
    check("too much", !no && errno == ENOMEM);
    no = calloc(most / 2, 3);
    check("too much", !no);
    no = realloc(NULL, most - 5);
    check("too much", !no);
    /* One that grows has the same contents and does not need its old place. */
    size_t n = 1000;
    int *grow = (int *)malloc(n * sizeof *grow);
    for (size_t i = 0; i < n; i++) grow[i] = (int)i;
    while (n < 20000000) {
        grow = (int *)realloc(grow, 2 * n * sizeof *grow);
        for (size_t i = n; i < 2 * n; i += 511) grow[i] = (int)i;
        n *= 2;
    }
    for (size_t i = 0; i < 1000; i++) ok = ok && grow[i] == (int)i;
    for (size_t k = 1000; k < n; k *= 2)
        for (size_t i = k; i < 2 * k; i += 511) ok = ok && grow[i] == (int)i;
    grow = (int *)realloc(grow, 50000);
    ok = ok && grow[999] == 999;
    free(grow);
    check("realloc", ok);
}

/* ---- texts */

static int by_name(const void *x, const void *y) { return strcmp(*(char *const *)x, *(char *const *)y); }

static void test_texts(void) {
    char out[64];
    static const long long numbers[] = {0, 7, -7, 123456789, -123456789, INT64_MAX, INT64_MIN};
    for (int i = 0; i < 7; i++) {
        say("lld", out, snprintf(out, sizeof out, "%lld|%012lld|%ld", numbers[i], numbers[i], (long)numbers[i]));
        say("d", out, snprintf(out, sizeof out, "%d|%05d|%s|", (int)numbers[i], (int)numbers[i], "x"));
    }
    say("cut", out, snprintf(out, 5, "%s/%s", "abc", "defg"));
    for (size_t n = 0; n < 70; n += 1 + n / 4) {
        char *names[70], store[70][8];
        for (size_t i = 0; i < n; i++) {
            snprintf(store[i], 8, "%d", (int)(rnd() % 5000));
            names[i] = store[i];
        }
        qsort(names, n, sizeof *names, by_name);
        bool ok = true;
        for (size_t i = 1; i < n; i++) ok = ok && strcmp(names[i - 1], names[i]) <= 0;
        say("qsort", n ? names[0] : "", ok);
    }
}

/* ---- files */

static void put_file(const char *path, const char *data, int mode) {
    int fd = open(path, O_WRONLY | O_CREAT | O_TRUNC | O_CLOEXEC, mode);
    result(path, write(fd, data, strlen(data)));
    close(fd);
}
static void test_files(void) {
    struct stat s;
    char data[100];
    result("open", open("none", O_RDONLY));
    result("mkdir", mkdir("d", 0777));
    result("mkdir", mkdir("d", 0777));
    result("mkdir", mkdir("x/y", 0777));
    put_file("d/file", "some text", 0666);
    result("open", open("d/file/more", O_RDONLY));
    result("open", open("d", O_WRONLY));
    result("stat", stat("d/file", &s));
    say("stat", "", S_ISREG(s.st_mode) * 1000LL + s.st_size);
    result("chmod", chmod("d/file", 0750));
    struct timespec times[2] = {{.tv_sec = 1234567890, .tv_nsec = 987654321}, {.tv_sec = -5, .tv_nsec = 1}};
    result("utimensat", utimensat(AT_FDCWD, "d/file", times, 0));
    result("stat", stat("d/file", &s));
    say("mode", "", s.st_mode);
    say("times", "", (s.st_atim.tv_sec + s.st_atim.tv_nsec) * 1000 + s.st_mtim.tv_sec * 10 + s.st_mtim.tv_nsec);
    result("utimensat", utimensat(AT_FDCWD, "none", times, 0));
    int fd = open("d/file", O_RDWR | O_APPEND);
    result("fcntl", fcntl(fd, F_GETFL) & (O_APPEND | O_ACCMODE));
    result("fcntl", fcntl(fd, F_SETFD, FD_CLOEXEC));
    result("fcntl", fcntl(fd, F_GETFD));
    result("pread", pread(fd, data, 4, 5));
    result("write", write(fd, "!", 1));
    result("fstat", fstat(fd, &s));
    say("size", "", s.st_size);
    result("ftruncate", ftruncate(fd, 3));
    result("read", read(fd, data, 100));
    result("isatty", isatty(fd));
    result("close", close(fd));
    result("close", close(fd));
    result("isatty", isatty(99));
    struct winsize w;
    result("ioctl", ioctl(99, TIOCGWINSZ, &w));
    result("access", access("d/file", R_OK));
    result("access", access("none", F_OK));
    result("rename", rename("d/file", "d/other"));
    result("rename", rename("d/file", "d/other"));
    result("unlink", unlink("d"));
    result("rmdir", rmdir("d"));

    /* paths with links */
    result("symlink", symlink("d", "to_d"));
    result("symlink", symlink("../to_d/other", "d/back"));
    result("symlink", symlink("loop_b", "loop_a"));
    result("symlink", symlink("loop_a", "loop_b"));
    result("symlink", symlink("/", "root"));
    result("symlink", symlink("nowhere", "dangling"));
    result("symlink", symlink("d", "to_d"));
    result("lstat", lstat("to_d", &s));
    say("link", "", S_ISLNK(s.st_mode) + 2 * s.st_size);
    result("readlink", readlink("d/back", data, 100));
    result("readlink", readlink("d/back", data, 5));
    result("readlink", readlink("d", data, 100));
    char here[4096];
    size_t cut = strlen(getcwd(here, sizeof here));
    static const char *const paths[] = {
        ".", "", "/", "//", "/..", "/../..", "d", "./d/.", "d/..", "d/../d/other", "d/other", "d/other/", "d/other/.",
        "d/other/..", "to_d", "to_d/", "to_d/other", "d/back", "to_d/back", "loop_a", "loop_a/x", "root", "root/",
        "root/tmp/..", "dangling", "dangling/x", "none", "none/..", "none/x",
        "d/none", "d//other", "../", "/usr/bin/../lib/.", "to_d/../root/usr", "d/other/x"};
    for (size_t i = 0; i < sizeof paths / sizeof *paths; i++) {
        char *p = realpath(paths[i], NULL);
        int e = errno;
        bool inside = p && !strncmp(p, here, cut);
        say(paths[i], !p ? "(none)" : inside ? p + cut : p, p ? inside : e);
        free(p);
    }
    char *longer = (char *)malloc(6001);
    memset(longer, 'x', 6000);
    longer[6000] = 0;
    result("realpath of a long name", realpath(longer, NULL) ? 0 : -1);
    longer[300] = 0;
    result("realpath of a long name", realpath(longer, NULL) ? 0 : -1);
    free(longer);
    result("chdir", chdir("to_d"));
    char *now = getcwd(NULL, 0);
    say("getcwd", now + cut, 0);
    free(now);
    result("getcwd", getcwd(here, 3) ? 0 : -1);
    result("chdir", chdir(".."));
    result("chdir", chdir("none"));

    /* folders */
    result("mkdir", mkdir("many", 0777));
    for (int i = 0; i < 1500; i++) {
        snprintf(data, sizeof data, "many/a rather long name of a file %05d", i);
        close(open(data, O_WRONLY | O_CREAT, 0666));
    }
    DIR *d = opendir("many");
    long long count = 0, sum = 0;
    for (struct dirent *e; (e = readdir(d));) {
        count++;
        if (e->d_name[0] == '.') continue;
        const char *number = e->d_name + strlen(e->d_name) - 5;
        sum += (number[1] - '0') * 1000 + (number[2] - '0') * 100 + (number[3] - '0') * 10 + number[4] - '0';
    }
    say("readdir", "", count * 10000000 + sum);
    result("closedir", closedir(d));
    result("opendir", opendir("none") ? 0 : -1);
    result("opendir", opendir("d/other") ? 0 : -1);

    char name[] = "tempXXXXXX";
    fd = mkstemp(name);
    check("mkstemp", fd >= 0 && !strncmp(name, "temp", 4) && strcmp(name, "tempXXXXXX") && stat(name, &s) == 0 &&
                         (s.st_mode & 0777) == 0600);
    close(fd);
    char bad[] = "none/XXXXXX";
    result("mkstemp", mkstemp(bad));
}

/* ---- environment */

static void show_env(void) {
    int n = 0;
    for (char **p = environ; *p; p++, n++)
        if (!strncmp(*p, "WRT_", 4)) say("environ", *p, 0);
    say("environ", "", n);
}
static void test_environment(void) {
    char *before = getenv("PATH");
    say("getenv", getenv("WRT_NONE"), 0);
    say("getenv", getenv("PATH") == before ? "same" : "other", 0);
    result("setenv", setenv("WRT_A", "1", 1));
    result("setenv", setenv("WRT_AB", "2=3", 1));
    result("setenv", setenv("WRT_A", "no", 0));
    say("getenv", getenv("WRT_A"), 0);
    say("getenv", getenv("WRT_AB"), 0);
    result("setenv", setenv("WRT_A", "", 1));
    say("getenv", getenv("WRT_A"), 0);
    say("getenv", getenv("WRT_"), 0);
    result("setenv", setenv("", "1", 1));
    result("setenv", setenv("A=B", "1", 1));
    result("unsetenv", unsetenv("A=B"));
    show_env();
    result("unsetenv", unsetenv("WRT_A"));
    result("unsetenv", unsetenv("WRT_A"));
    say("getenv", getenv("WRT_A"), 0);
    for (int i = 0; i < 40; i++) {
        char name[20];
        snprintf(name, sizeof name, "WRT_%d", i);
        setenv(name, name, 1);
    }
    for (int i = 0; i < 40; i += 2) {
        char name[20];
        snprintf(name, sizeof name, "WRT_%d", i);
        unsetenv(name);
    }
    show_env();
}

/* ---- processes and signals */

static int run(char *const args[], int *code) {
    int fds[2], status;
    char out[3000];
    if (pipe(fds) != 0) return -1;
    pid_t pid = fork();
    if (pid == 0) {
        dup2(fds[1], 1);
        close(fds[0]);
        close(fds[1]);
        execvp(args[0], args);
        _exit(200 + (errno == ENOENT) + 2 * (errno == EACCES) + 4 * (errno == ENOEXEC));
    }
    close(fds[1]);
    size_t n = 0;
    for (ssize_t k; (k = read(fds[0], out + n, sizeof out - 1 - n)) > 0;) n += (size_t)k;
    close(fds[0]);
    out[n] = 0;
    pid_t p = waitpid(pid, &status, 0);
    *code = WIFEXITED(status) ? WEXITSTATUS(status) : -WTERMSIG(status);
    say(args[0], out, *code);
    return p == pid;
}
#define RUN(...) do { char *args[] = {__VA_ARGS__, NULL}; int code; say("run", "", run(args, &code)); } while (0)

static volatile sig_atomic_t caught;
static void on_signal(int sig) { caught = caught * 100 + sig; }
static void at_end(void) { say("atexit", "first", 0); }
static void at_end_too(void) { say("atexit", "second", 0); }

static void test_processes(void) {
    RUN((char *)"sh", (char *)"-c", (char *)"echo \"$WRT_1\"; exit 7");
    RUN((char *)"/bin/sh", (char *)"-c", (char *)"kill -9 $$");
    RUN((char *)"wrt-no-such-program");
    RUN((char *)"./wrt-no-such-program");
    RUN((char *)"");
    put_file("script", "echo script \"$1\" \"$2\"\n", 0777);
    RUN((char *)"./script", (char *)"a b", (char *)"c");
    put_file("d/script2", "#!/bin/sh\necho with a first line $1\n", 0777);
    put_file("d/plain", "echo plain\n", 0666);
    RUN((char *)"./d/plain");
    char *path = getenv("PATH");
    char *keep = path ? strcpy((char *)malloc(strlen(path) + 1), path) : NULL;
    setenv("PATH", "none:d", 1);
    RUN((char *)"script2", (char *)"x");
    RUN((char *)"plain");
    RUN((char *)"sh", (char *)"-c", (char *)"echo no");
    setenv("PATH", "none:", 1); /* the last one is the current folder */
    RUN((char *)"script", (char *)"y");
    unsetenv("PATH");
    RUN((char *)"sh", (char *)"-c", (char *)"echo without PATH");
    if (keep) setenv("PATH", keep, 1);
    free(keep);

    struct sigaction to = {.sa_handler = on_signal, .sa_flags = SA_NODEFER}, old;
    sigemptyset(&to.sa_mask);
    result("sigaction", sigaction(SIGUSR1, &to, &old));
    check("old handler", old.sa_handler == SIG_DFL);
    result("kill", kill(getpid(), SIGUSR1));
    result("sigaction", sigaction(SIGUSR1, NULL, &old));
    say("flags", old.sa_handler == on_signal ? "ours" : "other", old.sa_flags & SA_NODEFER);
    check("signal", signal(SIGUSR2, on_signal) == SIG_DFL && signal(SIGUSR2, on_signal) == on_signal);
    kill(getpid(), SIGUSR2);
    say("caught", "", caught);
    check("signal", signal(SIGUSR2, SIG_IGN) == on_signal);
    kill(getpid(), SIGUSR2);
    say("caught", "", caught);
    check("signal", signal(99, SIG_IGN) == SIG_ERR && errno == EINVAL);
    result("kill", kill(getpid(), 99));
    struct rlimit r;
    result("getrlimit", getrlimit(RLIMIT_CORE, &r));
    r.rlim_cur = 0;
    result("setrlimit", setrlimit(RLIMIT_CORE, &r));

    /* memory and files that two processes share */
    int *shared = (int *)mmap(NULL, 4096, PROT_READ | PROT_WRITE, MAP_SHARED | MAP_ANONYMOUS, -1, 0);
    int fd = memfd_create("x", MFD_CLOEXEC), status;
    pid_t self = getpid(), pid = fork();
    if (pid == 0) {
        *shared = getppid() == self ? 42 : 1;
        prctl(PR_SET_PDEATHSIG, SIGKILL);
        pwrite(fd, "child", 5, 10);
        exit(3);
    }
    result("waitpid", waitpid(pid, &status, 0) == pid);
    say("status", "", WEXITSTATUS(status) * 100 + *shared);
    char data[6] = "";
    result("pread", pread(fd, data, 5, 10));
    say("shared", data, 0);
    result("waitpid", waitpid(-1, &status, WNOHANG));
    struct flock l = {.l_type = F_WRLCK, .l_whence = SEEK_SET};
    result("lock", fcntl(fd, F_SETLK, &l));

    struct pollfd p = {.fd = fd, .events = POLLIN};
    result("poll", poll(&p, 1, 0));
    result("poll", poll(NULL, 0, 1));
    check("atexit", atexit(at_end) == 0 && atexit(at_end_too) == 0);
}

/* ---- the system */

static double seconds(const struct timespec *t) { return (double)t->tv_sec + (double)t->tv_nsec * 1e-9; }
static void test_system(void) {
    struct utsname u;
    result("uname", uname(&u));
    say(u.sysname, u.machine, 0);
    say(u.nodename, u.release, 0);
    say("processors", "", sysconf(_SC_NPROCESSORS_ONLN));
    static const clockid_t clocks[] = {CLOCK_REALTIME, CLOCK_MONOTONIC, CLOCK_PROCESS_CPUTIME_ID};
    for (int i = 0; i < 3; i++) {
        struct timespec x, y, z;
        int ok = clock_gettime(clocks[i], &x);
        long r = clock_by_call(clocks[i], &y);
        ok |= clock_gettime(clocks[i], &z);
        check("clock", !ok && !r && seconds(&x) <= seconds(&y) + 1e-6 && seconds(&y) <= seconds(&z) + 1e-6 &&
                           seconds(&z) - seconds(&x) < 0.1);
    }
    struct timespec x, y, t = {.tv_sec = 0, .tv_nsec = 20000000};
    result("clock", clock_gettime(12345, &x));
    clock_gettime(CLOCK_MONOTONIC, &x);
    result("nanosleep", nanosleep(&t, &t));
    clock_gettime(CLOCK_MONOTONIC, &y);
    check("slept", seconds(&y) - seconds(&x) >= 0.02 && seconds(&y) - seconds(&x) < 1);
    /* 64 bits of a clock are read without a call into the system. */
    double most = 0;
    for (int i = 0; i < 1000; i++) {
        clock_gettime(CLOCK_MONOTONIC, &x);
        if (seconds(&x) < most) check("clock goes back", false);
        most = seconds(&x);
    }
}

int main(int argc, char **argv) {
    say("arguments", argc > 2 ? argv[2] : "(none)", argc);
    say("end", "", argv[argc] == NULL);
    test_bytes();
    test_memory();
    test_texts();
    test_files();
    test_environment();
    test_processes();
    test_system();
    return 5;
}
