/* Native side of std/_process.wr: values as bytes, processes made with fork, and channels between them.
 * Uses the helpers of _host_native.c. */

/* ------------------------------------------------------------------------------ values as bytes */

/* One value is written or read at a time. The first 8 bytes are kept free for the length. */
static wo_buf wp_out;
static const char *wp_at, *wp_end;

/* A buffer that once had a very big value in it does not stay so. */
static void wp_reuse(wo_buf *b) {
    if (b->cap > (size_t)1 << 24) {
        free(b->data);
        memset(b, 0, sizeof *b);
    }
    b->len = 0;
}
static void wp_add(const void *data, size_t n) {
    if (wp_out.len + n <= wp_out.cap) {
        memcpy(wp_out.data + wp_out.len, data, n);
        wp_out.len += n;
    } else if (!wo_add(&wp_out, (const char *)data, n)) {
        wr_oom();
    }
}

/* Numbers of the objects and long texts that were met before, by address. */
static struct { const void **keys; int64_t *numbers; size_t cap, count; } wp_met;
/* The texts among them on the way back; NULL stands for an object, which the library keeps. */
static struct { wr_str **data; size_t cap, count; } wp_texts;

static int64_t wp_number(const void *p) {
    if (2 * (wp_met.count + 1) > wp_met.cap) {
        size_t cap = wp_met.cap ? 2 * wp_met.cap : 64;
        const void **keys = (const void **)calloc(cap, sizeof *keys);
        int64_t *numbers = (int64_t *)malloc(cap * sizeof *numbers);
        if (!keys || !numbers) wr_oom();
        for (size_t i = 0; i < wp_met.cap; i++) {
            if (!wp_met.keys[i]) continue;
            size_t k = (size_t)wr_hash_i64((int64_t)(uintptr_t)wp_met.keys[i]) & (cap - 1);
            while (keys[k]) k = (k + 1) & (cap - 1);
            keys[k] = wp_met.keys[i];
            numbers[k] = wp_met.numbers[i];
        }
        free((void *)wp_met.keys);
        free(wp_met.numbers);
        wp_met.keys = keys;
        wp_met.numbers = numbers;
        wp_met.cap = cap;
    }
    size_t k = (size_t)wr_hash_i64((int64_t)(uintptr_t)p) & (wp_met.cap - 1);
    while (wp_met.keys[k]) {
        if (wp_met.keys[k] == p) return wp_met.numbers[k];
        k = (k + 1) & (wp_met.cap - 1);
    }
    wp_met.keys[k] = p;
    wp_met.numbers[k] = (int64_t)wp_met.count++;
    return -1;
}
inline int64_t wr_proc_number(int64_t id) { return wp_number((const void *)(uintptr_t)id); }

inline void wr_proc_write(void) {
    static const char room[8];
    wp_reuse(&wp_out);
    wp_add(room, sizeof room);
    if (wp_met.count) memset((void *)wp_met.keys, 0, wp_met.cap * sizeof *wp_met.keys);
    wp_met.count = 0;
}
inline void wr_proc_put_byte(int64_t x) {
    char c = (char)x;
    wp_add(&c, 1);
}
/* Small numbers take one byte, others a byte with the number of bytes that follow. */
inline void wr_proc_put_int(int64_t x) {
    uint64_t u = (uint64_t)x << 1 ^ (uint64_t)(x >> 63);
    unsigned char b[9];
    size_t n = 1;
    if (u < 0xF8) {
        b[0] = (unsigned char)u;
    } else {
        for (; u; u >>= 8) b[n++] = (unsigned char)u;
        b[0] = (unsigned char)(0xF8 + n - 2);
    }
    wp_add(b, n);
}
inline void wr_proc_put_float(double x) { wp_add(&x, sizeof x); }
inline void wr_proc_put_str(const wr_str *s) {
    bool again = s->rc != 1 && s->len >= 32;
    int64_t n = again ? wp_number(s) : -1;
    if (n >= 0) {
        wr_proc_put_int(-1 - n);
        return;
    }
    wr_proc_put_int((int64_t)s->len * 2 + again);
    wp_add(s->data, (size_t)s->len);
}

_Noreturn static WR_NOINLINE void wp_cut(void) { wr_panic("a value from another process is incomplete", 0); }
WR_INLINE const char *wp_take(size_t n) {
    const char *p = wp_at;
    if (WR_UNLIKELY((size_t)(wp_end - p) < n)) wp_cut();
    wp_at = p + n;
    return p;
}
static void wp_keep(wr_str *s) {
    if (wp_texts.count == wp_texts.cap) {
        wp_texts.cap = 2 * wp_texts.cap + 16;
        wr_str **p = (wr_str **)realloc((void *)wp_texts.data, wp_texts.cap * sizeof *p);
        if (!p) wr_oom();
        wp_texts.data = p;
    }
    wp_texts.data[wp_texts.count++] = s;
}
/* The number of a new object that is met several times. */
inline int64_t wr_proc_met(void) {
    wp_keep(NULL);
    return (int64_t)wp_texts.count - 1;
}
/* After the last part of a value. */
inline void wr_proc_done(void) {
    for (size_t i = 0; i < wp_texts.count; i++)
        if (wp_texts.data[i]) wr_str_release(wp_texts.data[i]);
    wp_texts.count = 0;
    wp_at = wp_end = NULL;
}
inline int64_t wr_proc_get_byte(void) { return (unsigned char)*wp_take(1); }
inline int64_t wr_proc_get_int(void) {
    uint64_t u = (unsigned char)*wp_take(1);
    if (u >= 0xF8) {
        size_t n = (size_t)(u - 0xF8 + 1);
        const unsigned char *p = (const unsigned char *)wp_take(n);
        u = 0;
        while (n--) u = u << 8 | p[n];
    }
    return (int64_t)(u >> 1) ^ -(int64_t)(u & 1);
}
inline double wr_proc_get_float(void) {
    double x;
    memcpy(&x, wp_take(sizeof x), sizeof x);
    return x;
}
inline wr_str *wr_proc_get_str(void) {
    int64_t n = wr_proc_get_int();
    if (n < 0) return wr_str_retain(wp_texts.data[-1 - n]);
    wr_str *s = wr_str_new(wp_take((size_t)(n >> 1)), (wr_len)(n >> 1));
    if (n & 1) wp_keep(wr_str_retain(s));
    return s;
}

/* Where an error was raised, for the report about one that nobody catches. */
inline int64_t wr_proc_raised(void) { return wr_raised.at; }
inline void wr_proc_raise_at(int64_t at) {
    if (at) wr_site = (wr_loc)at;
}

#if defined(_WIN32)
/* ---------------------------------------------------------------------------------- Windows */

/* No fork: std/_process.wr does the work in this process and calls nothing of this. */
inline bool wr_proc_can_fork(void) { return false; }
inline int64_t wr_proc_board(void) { return 0; }
inline void wr_proc_board_end(int64_t board) { (void)board; }
inline int64_t wr_proc_claim(int64_t board, int64_t known) { return (void)board, (void)known, -1; }
inline bool wr_proc_begin(int64_t board, int64_t task) { return (void)board, (void)task, false; }
inline int64_t wr_proc_unclaimed(int64_t board, int64_t known) { return (void)board, (void)known, 0; }
inline int64_t wr_proc_owner(int64_t board, int64_t task) { return (void)board, (void)task, 0; }
inline bool wr_proc_cancel(int64_t board, int64_t task) { return (void)board, (void)task, false; }
inline int64_t wr_proc_fork(int64_t group, bool daemon) { return (void)group, (void)daemon, -1; }
inline void wr_proc_send(void) {}
inline void wr_proc_exit(int64_t code) { wr_exit(code); }
inline int64_t wr_proc_wait(double timeout) { return (void)timeout, 0; }
inline int64_t wr_proc_group(int64_t child) { return (void)child, 0; }
inline bool wr_proc_ready(void) { return false; }
inline int64_t wr_proc_status(int64_t child) { return (void)child, 0; }
inline int64_t wr_proc_pid(int64_t child) { return (void)child, 0; }
inline bool wr_proc_mine(int64_t child) { return (void)child, false; }
inline void wr_proc_kill(int64_t child, bool hard) { (void)child, (void)hard; }
inline bool wr_proc_join(int64_t child, double timeout) { return (void)child, (void)timeout, true; }
inline void wr_proc_forget(int64_t child) { (void)child; }
inline void wr_proc_end_group(int64_t group) { (void)group; }
inline int64_t wr_proc_channel(int64_t room) { return (void)room, 0; }
inline int64_t wr_proc_channel_put(int64_t c, double timeout) { return (void)c, (void)timeout, 0; }
inline int64_t wr_proc_channel_get(int64_t c, double timeout, bool take) { return (void)c, (void)timeout, (void)take, 0; }
inline int64_t wr_proc_channel_len(int64_t c) { return (void)c, 0; }
inline void wr_proc_channel_end(int64_t c) { (void)c; }
inline void wr_proc_channel_close(int64_t c, int64_t ends) { (void)c, (void)ends; }
inline int64_t wr_proc_lock(void) { return 0; }
inline bool wr_proc_lock_take(int64_t lock, double timeout) { return (void)lock, (void)timeout, true; }
inline void wr_proc_lock_give(int64_t lock) { (void)lock; }
inline void wr_proc_lock_end(int64_t lock) { (void)lock; }

#else
/* ------------------------------------------------------------------------------------ POSIX */

#include <sys/mman.h>
#if defined(__linux__)
#include <sys/prctl.h>
#endif

inline bool wr_proc_can_fork(void) { return true; }

static bool wp_write(int fd, const char *data, size_t n) {
    while (n) {
        ssize_t k = write(fd, data, n);
        if (k > 0) {
            data += k;
            n -= (size_t)k;
        } else if (k < 0 && errno != EINTR) {
            return false;
        }
    }
    return true;
}
/* Milliseconds for poll until `end`, which is 0 for never; at most `most`. */
static int wp_left(double end, int most) {
    if (end == 0) return most;
    double left = (end - wr_time_mono()) * 1000;
    return left <= 0 ? 0 : left >= most ? most : (int)left + 1;
}

/* ---- the tasks of a group of workers */

/* Shared by all of them: who has taken each task, -1 for a task that was withdrawn, and the number of the first one
 * that may be free. The system only uses memory for the part that has been written. */
enum { WP_TASKS = 1 << 24 };
typedef struct { int64_t next; int32_t owner[WP_TASKS]; } wp_board;

inline int64_t wr_proc_board(void) {
#if !defined(MAP_NORESERVE)
#define MAP_NORESERVE 0
#endif
    void *p = mmap(NULL, sizeof(wp_board), PROT_READ | PROT_WRITE, MAP_SHARED | MAP_ANONYMOUS | MAP_NORESERVE, -1, 0);
    return p == MAP_FAILED ? (wr_file_failed(), 0) : (int64_t)(uintptr_t)p;
}
inline void wr_proc_board_end(int64_t board) { munmap((void *)(uintptr_t)board, sizeof(wp_board)); }

/* Takes a task for `who` if it is free. */
static bool wp_own(wp_board *b, int64_t task, int32_t who) {
    int32_t nobody = 0;
    return __atomic_compare_exchange_n(&b->owner[task], &nobody, who, false, __ATOMIC_ACQ_REL, __ATOMIC_ACQUIRE);
}
/* The next free task below `known`, which belongs to this process then if it is to be taken. -1 when there is none.
 * The owner is written first: a process may end after any step. */
static int64_t wp_free(wp_board *b, int64_t known, bool take) {
    int64_t i = __atomic_load_n(&b->next, __ATOMIC_ACQUIRE);
    if (known > WP_TASKS) known = WP_TASKS;
    while (i < known) {
        bool found = take ? wp_own(b, i, (int32_t)getpid()) : !__atomic_load_n(&b->owner[i], __ATOMIC_ACQUIRE);
        if (found && !take) return i;
        int64_t at = i;
        bool moved = __atomic_compare_exchange_n(&b->next, &at, i + 1, false, __ATOMIC_ACQ_REL, __ATOMIC_ACQUIRE);
        if (found) return i;
        i = moved ? i + 1 : at;
    }
    return -1;
}
inline int64_t wr_proc_claim(int64_t board, int64_t known) { return wp_free((wp_board *)(uintptr_t)board, known, true); }
/* The same for one task. */
inline bool wr_proc_begin(int64_t board, int64_t task) { return wp_own((wp_board *)(uintptr_t)board, task, (int32_t)getpid()); }
/* How many tasks from the first free one on there are. Some of them may be taken. */
inline int64_t wr_proc_unclaimed(int64_t board, int64_t known) {
    int64_t i = wp_free((wp_board *)(uintptr_t)board, known, false);
    return i < 0 ? 0 : known - i;
}
inline int64_t wr_proc_owner(int64_t board, int64_t task) {
    return __atomic_load_n(&((wp_board *)(uintptr_t)board)->owner[task], __ATOMIC_ACQUIRE);
}
/* Whether nobody had started the task. */
inline bool wr_proc_cancel(int64_t board, int64_t task) { return wp_own((wp_board *)(uintptr_t)board, task, -1); }

/* ---- processes */

typedef struct wp_child {
    struct wp_child *next;
    pid_t pid;
    int fd; /* what it sends; the end of the file is its end */
    bool daemon, ended, mine, dropped;
    int status;
    int64_t group;
    wo_buf in;
    size_t at;
} wp_child;

/* All children of this process that the library still knows. */
static wp_child *wp_children;
/* In a child: the way to its parent. */
static int wp_up = -1;
static pid_t wp_parent, wp_starter;

static void wp_reap(wp_child *c, bool wait) {
    int status = 0;
    pid_t p;
    if (c->ended || !c->mine) return;
    while ((p = waitpid(c->pid, &status, wait ? 0 : WNOHANG)) < 0 && errno == EINTR) {}
    if (p == 0) return;
    c->ended = true;
    c->status = p < 0 ? 0 : WIFSIGNALED(status) ? -WTERMSIG(status) : WEXITSTATUS(status);
}

/* Frees the children that have ended and that nobody asks for. */
static void wp_sweep(void) {
    for (wp_child **p = &wp_children, *c; (c = *p);) {
        if (c->dropped) wp_reap(c, false);
        if (!c->dropped || !c->ended) {
            p = &c->next;
            continue;
        }
        *p = c->next;
        wo_close(&c->fd);
        free(c->in.data);
        free(c);
    }
}

/* The end of a process: the workers go at once, the program waits for the others, but not after `os._exit`. */
static void wp_finish(void) {
    if (getpid() != wp_starter) return;
    for (int round = 0; round < 2; round++)
        for (wp_child *c = wp_children; c; c = c->next) {
            if (c->ended || !c->mine || c->daemon != !round) continue;
            if (c->daemon) kill(c->pid, SIGKILL);
            else if (wo_hurry) continue;
            wo_close(&c->fd);
            wp_reap(c, true);
        }
}

/* 0 in the new process, -1 without one. */
inline int64_t wr_proc_fork(int64_t group, bool daemon) {
    int fds[2];
    if (!wo_pipe(fds)) return wr_file_failed(), -1;
    wp_child *c = (wp_child *)calloc(1, sizeof *c);
    if (!c) wr_oom();
    wp_sweep();
    wr_flush();
    fflush(NULL);
    pid_t self = getpid();
    if (wp_starter != self) {
        if (!wp_starter) atexit(wp_finish);
        wp_starter = self;
        wr_at_end = wp_finish;
    }
    pid_t pid = fork();
    if (pid < 0) {
        wr_file_failed();
        close(fds[0]);
        close(fds[1]);
        free(c);
        return -1;
    }
    if (pid == 0) {
        free(c);
        /* What belongs to the parent alone. */
        for (c = wp_children; c; c = c->next) {
            wo_close(&c->fd);
            c->mine = false;
        }
        wp_children = NULL;
        close(fds[0]);
        if (wp_up >= 0) close(wp_up);
        wp_up = fds[1];
        wp_parent = self;
#if defined(__linux__)
        if (daemon) prctl(PR_SET_PDEATHSIG, SIGKILL);
#endif
        if (getppid() != self) _exit(1);
        int null = open("/dev/null", O_RDONLY);
        if (null > 0) {
            dup2(null, 0);
            close(null);
        }
        wr_in_at = wr_in_end = 0;
        wr_in_done = false;
        return 0;
    }
    close(fds[1]);
    c->pid = pid;
    c->fd = fds[0];
    c->group = group;
    c->daemon = daemon;
    c->mine = true;
    c->next = wp_children;
    wp_children = c;
    return (int64_t)(uintptr_t)c;
}

static void wp_seal(void) {
    uint64_t n = wp_out.len - 8;
    memcpy(wp_out.data, &n, 8);
}
/* In a child: gives the written value to the parent. */
inline void wr_proc_send(void) {
    wr_flush();
    fflush(NULL);
    wp_seal();
    signal(SIGPIPE, SIG_IGN); /* the parent may be gone */
    if (!wp_write(wp_up, wp_out.data, wp_out.len)) _exit(1);
}
inline void wr_proc_exit(int64_t code) {
    wr_flush();
    fflush(NULL);
    wp_finish();
    _exit((int)(code & 0xFF));
}

/* Is a whole value there? Then it is the one to be read next. */
static bool wp_next(wp_child *c) {
    uint64_t n;
    if (c->in.len - c->at < 8) return false;
    memcpy(&n, c->in.data + c->at, 8);
    if (c->in.len - c->at - 8 < n) return false;
    wp_at = c->in.data + c->at + 8;
    wp_end = wp_at + n;
    c->at += 8 + (size_t)n;
    return true;
}
static void wp_fill(wp_child *c) {
    if (c->at) {
        memmove(c->in.data, c->in.data + c->at, c->in.len - c->at);
        c->in.len -= c->at;
        c->at = 0;
    }
    if (c->in.cap - c->in.len < 65536) {
        size_t cap = 2 * c->in.cap + 131072;
        char *p = (char *)realloc(c->in.data, cap);
        if (!p) wr_oom();
        c->in.data = p;
        c->in.cap = cap;
    }
    ssize_t n = read(c->fd, c->in.data + c->in.len, c->in.cap - c->in.len);
    if (n > 0) c->in.len += (size_t)n;
    else if (n == 0 || (errno != EINTR && errno != EAGAIN)) wo_close(&c->fd);
}

/* A child of any group that has sent a value, which can be read then, or that has ended. 0 when the time is over
 * (a negative one is endless) or when there is none. Group 0 is for processes that send nothing. */
inline int64_t wr_proc_wait(double timeout) {
    double end = timeout < 0 ? 0 : wr_time_mono() + timeout;
    struct pollfd some[64], *fds = some;
    size_t cap = 64;
    int64_t found = 0;
    for (;;) {
        size_t n = 0;
        for (wp_child *c = wp_children; c && !found; c = c->next) {
            if (!c->group || c->dropped) continue;
            if (wp_next(c)) {
                found = (int64_t)(uintptr_t)c;
            } else if (c->fd < 0) {
                wp_reap(c, true);
                found = (int64_t)(uintptr_t)c;
            } else {
                if (n == cap) {
                    struct pollfd *more = (struct pollfd *)malloc(2 * cap * sizeof *more);
                    if (!more) wr_oom();
                    memcpy(more, fds, n * sizeof *more);
                    if (fds != some) free(fds);
                    fds = more;
                    cap *= 2;
                }
                fds[n++] = (struct pollfd){.fd = c->fd, .events = POLLIN};
            }
        }
        if (found || !n) break;
        int ready = poll(fds, (nfds_t)n, end == 0 ? -1 : wp_left(end, 1000000));
        if (ready == 0 && end != 0 && wr_time_mono() >= end) break;
        if (ready <= 0) continue;
        size_t i = 0;
        for (wp_child *c = wp_children; c && i < n; c = c->next)
            if (c->group && !c->dropped && fds[i++].revents) wp_fill(c);
    }
    if (fds != some) free(fds);
    return found;
}

#define WP_CHILD(child) ((wp_child *)(uintptr_t)(child))
/* Has the child of the last wr_proc_wait sent a value? */
inline bool wr_proc_ready(void) { return wp_at != NULL; }
inline int64_t wr_proc_group(int64_t child) { return WP_CHILD(child)->group; }
inline int64_t wr_proc_status(int64_t child) { return WP_CHILD(child)->status; }
inline int64_t wr_proc_pid(int64_t child) { return WP_CHILD(child)->pid; }
/* False in the children of the process that started it. */
inline bool wr_proc_mine(int64_t child) { return WP_CHILD(child)->mine; }
inline void wr_proc_kill(int64_t child, bool hard) {
    wp_child *c = WP_CHILD(child);
    if (c->mine && !c->ended) kill(c->pid, hard ? SIGKILL : SIGTERM);
}
/* Waits for the end of a process that sends nothing. */
inline bool wr_proc_join(int64_t child, double timeout) {
    wp_child *c = WP_CHILD(child);
    double end = timeout < 0 ? 0 : wr_time_mono() + timeout;
    if (!c->mine) return false;
    while (!c->ended && c->fd >= 0) {
        struct pollfd one = {.fd = c->fd, .events = POLLIN};
        int ready = poll(&one, 1, end == 0 ? -1 : wp_left(end, 1000000));
        if (ready > 0) wo_close(&c->fd);
        else if (ready == 0 && end != 0 && wr_time_mono() >= end) return false;
    }
    wp_reap(c, true);
    return true;
}
/* The program has no use for it any more. It may still be running. */
inline void wr_proc_forget(int64_t child) {
    wp_child *c = WP_CHILD(child);
    c->dropped = true;
    if (c->mine) wp_sweep();
}
/* Stops all processes of a group. */
inline void wr_proc_end_group(int64_t group) {
    for (wp_child *c = wp_children; c; c = c->next) {
        if (c->group != group) continue;
        if (!c->ended) kill(c->pid, SIGKILL);
        wo_close(&c->fd);
        wp_reap(c, true);
        c->dropped = true;
    }
    wp_sweep();
}

/* Can no other process do anything any more that this one could wait for? */
static bool wp_alone(void) {
    if (wp_up >= 0 && getppid() == wp_parent) return false;
    for (wp_child *c = wp_children; c; c = c->next) {
        wp_reap(c, false);
        if (!c->ended) return false;
    }
    return true;
}

/* ---- files without a name, which every process can use that inherits them */

static int wp_file(void) {
#if defined(__linux__) && defined(MFD_CLOEXEC)
    int fd = memfd_create("wear", MFD_CLOEXEC);
    if (fd >= 0) return fd;
#endif
    const char *folder = getenv("TMPDIR");
    char name[4096];
    snprintf(name, sizeof name, "%s/wearXXXXXX", folder && *folder && strlen(folder) < 4000 ? folder : "/tmp");
    int f = mkstemp(name);
    if (f < 0) return wr_file_failed(), -1;
    unlink(name);
    fcntl(f, F_SETFD, FD_CLOEXEC);
    return f;
}
/* The system opens the lock when the process that has it ends. */
static bool wp_lock(int fd, short kind, bool wait) {
    struct flock l = {.l_type = kind, .l_whence = SEEK_SET};
    int r;
    while ((r = fcntl(fd, wait ? F_SETLKW : F_SETLK, &l)) < 0 && errno == EINTR) {}
    return r == 0;
}

/* ---- channels: values that wait in a file until somebody takes them. Nobody has to wait to put one there, unless
 * the channel has room for a limited number. */

typedef struct { int64_t room, count, from, to; int32_t takers, givers, ended; } wp_head;
/* `filled` wakes those who wait for a value, `freed` those who wait for room. */
typedef struct { wp_head *head; int fd, filled[2], freed[2]; } wp_channel;

inline int64_t wr_proc_channel(int64_t room) {
    wp_channel *c = (wp_channel *)calloc(1, sizeof *c);
    if (!c) wr_oom();
    c->freed[0] = c->freed[1] = -1;
    void *p = mmap(NULL, sizeof(wp_head), PROT_READ | PROT_WRITE, MAP_SHARED | MAP_ANONYMOUS, -1, 0);
    c->fd = wp_file();
    if (p == MAP_FAILED || c->fd < 0 || !wo_pipe(c->filled) || (room > 0 && !wo_pipe(c->freed))) {
        wr_file_failed();
        if (p != MAP_FAILED) munmap(p, sizeof(wp_head));
        wo_close(&c->fd);
        free(c);
        return 0;
    }
    for (int i = 0; i < 2; i++) {
        fcntl(c->filled[i], F_SETFL, O_NONBLOCK);
        if (room > 0) fcntl(c->freed[i], F_SETFL, O_NONBLOCK);
    }
    c->head = (wp_head *)p;
    c->head->room = room;
    return (int64_t)(uintptr_t)c;
}

static void wp_ring(int fd) {
    struct sigaction ignore = {.sa_handler = SIG_IGN}, before;
    sigaction(SIGPIPE, &ignore, &before);
    while (write(fd, "", 1) < 0 && errno == EINTR) {}
    sigaction(SIGPIPE, &before, NULL);
}
/* Waits with the lock open until somebody rings, for some time at most: nobody rings when a process ends. False when
 * nobody has the other end. */
static bool wp_listen(wp_channel *c, int bell, int32_t *waiting, double end) {
    char one;
    int most = wp_up >= 0 ? 1000 : 50;
    ++*waiting;
    wp_lock(c->fd, F_UNLCK, true);
    struct pollfd p = {.fd = bell, .events = POLLIN};
    int ready = poll(&p, 1, wp_left(end, most));
    ssize_t n = ready > 0 ? read(bell, &one, 1) : -1;
    wp_lock(c->fd, F_WRLCK, true);
    --*waiting;
    return n != 0;
}
static bool wp_at_file(int fd, char *data, size_t n, off_t at, bool out) {
    while (n) {
        ssize_t k = out ? pwrite(fd, data, n, at) : pread(fd, data, n, at);
        if (k > 0) {
            data += k;
            n -= (size_t)k;
            at += k;
        } else if (k == 0 || errno != EINTR) {
            return false;
        }
    }
    return true;
}

/* Results of the next two. */
enum { WP_FAILED = -1, WP_LATE = 0, WP_DONE = 1, WP_ALONE = 2, WP_CLOSED = 3 };

/* The written value. */
inline int64_t wr_proc_channel_put(int64_t channel, double timeout) {
    wp_channel *c = (wp_channel *)(uintptr_t)channel;
    wp_head *h = c->head;
    double end = timeout < 0 ? 0 : wr_time_mono() + timeout;
    if (c->filled[1] < 0) return WP_CLOSED;
    struct pollfd p = {.fd = c->filled[1], .events = POLLOUT};
    if (poll(&p, 1, 0) > 0 && (p.revents & POLLERR)) return WP_CLOSED;
    wp_seal();
    wp_lock(c->fd, F_WRLCK, true);
    int64_t result = WP_DONE;
    while (h->room > 0 && h->count >= h->room) {
        if (end != 0 && wr_time_mono() >= end) result = WP_LATE;
        else if (end == 0 && wp_alone()) result = WP_ALONE;
        else {
            wp_listen(c, c->freed[0], &h->givers, end);
            continue;
        }
        break;
    }
    if (result == WP_DONE) {
        if (wp_at_file(c->fd, wp_out.data, wp_out.len, (off_t)h->to, true)) {
            h->to += (int64_t)wp_out.len;
            h->count++;
            if (h->takers > 0) wp_ring(c->filled[1]);
        } else {
            wr_file_failed();
            result = WP_FAILED;
        }
    }
    wp_lock(c->fd, F_UNLCK, true);
    return result;
}

static wo_buf wp_taken;

/* With `take` the next value can be read then. */
inline int64_t wr_proc_channel_get(int64_t channel, double timeout, bool take) {
    wp_channel *c = (wp_channel *)(uintptr_t)channel;
    wp_head *h = c->head;
    double end = timeout < 0 ? 0 : wr_time_mono() + timeout;
    if (c->filled[0] < 0) return WP_CLOSED;
    wp_lock(c->fd, F_WRLCK, true);
    int64_t result = WP_DONE;
    bool closed = false;
    while (!h->count) {
        if (closed || h->ended) result = WP_CLOSED;
        else if (end != 0 && wr_time_mono() >= end) result = WP_LATE;
        else if (end == 0 && wp_alone()) result = WP_ALONE;
        else {
            closed = !wp_listen(c, c->filled[0], &h->takers, end);
            continue;
        }
        break;
    }
    if (result == WP_DONE && take) {
        uint64_t n = 0;
        bool ok = wp_at_file(c->fd, (char *)&n, 8, (off_t)h->from, false);
        wp_reuse(&wp_taken);
        if (ok && wp_taken.cap < n) {
            wp_taken.cap = (size_t)n + (size_t)n / 2;
            free(wp_taken.data);
            if (!(wp_taken.data = (char *)malloc(wp_taken.cap))) wr_oom();
        }
        ok = ok && wp_at_file(c->fd, wp_taken.data, (size_t)n, (off_t)h->from + 8, false);
        if (ok) {
            wp_at = wp_taken.data;
            wp_end = wp_at + n;
            h->from += 8 + (int64_t)n;
            h->count--;
            if (h->from == h->to) {
                /* Empty: the memory of a long queue goes back. */
                if (h->to > 1 << 20) ok = ftruncate(c->fd, 0) == 0;
                h->from = h->to = 0;
            } else if (h->from > 1 << 24 && h->from > h->to - h->from) {
                /* The first half has been read: the rest moves there. */
                char part[65536];
                int64_t left = h->to - h->from;
                for (int64_t at = 0; ok && at < left; at += (int64_t)sizeof part) {
                    size_t k = left - at < (int64_t)sizeof part ? (size_t)(left - at) : sizeof part;
                    ok = wp_at_file(c->fd, part, k, (off_t)(h->from + at), false) && wp_at_file(c->fd, part, k, (off_t)at, true);
                }
                h->from = 0;
                h->to = left;
                ok = ok && ftruncate(c->fd, (off_t)left) == 0;
            }
            if (h->givers > 0) wp_ring(c->freed[1]);
        }
        if (!ok) {
            wr_file_failed();
            result = WP_FAILED;
        }
    }
    wp_lock(c->fd, F_UNLCK, true);
    return result;
}

inline int64_t wr_proc_channel_len(int64_t channel) { return __atomic_load_n(&((wp_channel *)(uintptr_t)channel)->head->count, __ATOMIC_ACQUIRE); }

/* Nothing more will be put there: those who wait for something need not wait. */
inline void wr_proc_channel_end(int64_t channel) {
    wp_channel *c = (wp_channel *)(uintptr_t)channel;
    wp_lock(c->fd, F_WRLCK, true);
    c->head->ended = 1;
    for (int32_t i = 0; i < c->head->takers; i++) wp_ring(c->filled[1]);
    wp_lock(c->fd, F_UNLCK, true);
}

/* ends: 1 = nothing will be taken here, 2 = nothing will be put here. The last one closes everything. */
inline void wr_proc_channel_close(int64_t channel, int64_t ends) {
    wp_channel *c = (wp_channel *)(uintptr_t)channel;
    if (ends & 1) {
        wo_close(&c->filled[0]);
        wo_close(&c->freed[1]);
    }
    if (ends & 2) {
        wo_close(&c->filled[1]);
        wo_close(&c->freed[0]);
    }
    if (c->filled[0] >= 0 || c->filled[1] >= 0) return;
    munmap(c->head, sizeof(wp_head));
    close(c->fd);
    free(c);
}

/* ---- locks */

inline int64_t wr_proc_lock(void) { return wp_file() + 1; }
inline bool wr_proc_lock_take(int64_t lock, double timeout) {
    int fd = (int)lock - 1;
    if (timeout < 0) return wp_lock(fd, F_WRLCK, true);
    double end = wr_time_mono() + timeout;
    for (int ms = 1; !wp_lock(fd, F_WRLCK, false); ms = ms < 10 ? ms + 1 : 10) {
        if (wr_time_mono() >= end) return false;
        poll(NULL, 0, wp_left(end, ms));
    }
    return true;
}
inline void wr_proc_lock_give(int64_t lock) { wp_lock((int)lock - 1, F_UNLCK, true); }
inline void wr_proc_lock_end(int64_t lock) { close((int)lock - 1); }

#endif
