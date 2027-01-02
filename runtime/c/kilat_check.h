/* Finds mistakes in the counting of references: the variant WRK_CHECKED of kilat.c, which only tests use.
 *
 * Every block of memory comes from here, also those of the runtime and of the native modules: the program is linked
 * with --wrap for the functions of libc, and WR_LIBC_MALLOC makes the runtime use them. A block that has come to its
 * end is filled and kept for a long time, so whoever still uses it reads nonsense or changes what nobody may change.
 * New blocks are filled, too, for code that relies on fields it did not set.
 *
 * A mistake ends the process with exit code 99 and a line such as
 *
 *   checked run: release of a dead object, by 0x8012f3 (block 17 of 40 bytes, made by 0x801123,
 *   ended by 0x8011c8)
 *
 * The addresses are those behind the calls; Stub::function_at tells which function that is. The environment variable
 * WRK_LEAKS=1 adds a list of the blocks that are still alive to the report of leaks.
 *
 * Included behind kilat.h.
 */
#ifndef WEAR_KILAT_CHECK_H
#define WEAR_KILAT_CHECK_H

#if !defined(WR_DEBUG) || !defined(WR_LIBC_MALLOC)
#error "needs WR_DEBUG and WR_LIBC_MALLOC"
#endif

#include <elf.h>
#include <signal.h>
#include <stdlib.h>
#include <sys/auxv.h>
#include <ucontext.h>
#include <unistd.h>

enum {
    WRK_FRESH = 0xA5,
    WRK_DEAD = 0x5A, /* as a count it is not one of an immortal object, so changes of it leave a trace */
    WRK_GUARD = 0xFD,
    WRK_GUARD_SIZE = 16, /* bytes in front of and behind every block */
    WRK_KEPT = 1 << 20   /* at most so many dead blocks, and */
};
#define WRK_KEPT_BYTES ((size_t)64 << 20)

void *__real_malloc(size_t size);
void *__real_calloc(size_t count, size_t size);
void __real_free(void *p);
void *__wrap_malloc(size_t size);
void *__wrap_calloc(size_t count, size_t size);
void *__wrap_realloc(void *p, size_t size);
void __wrap_free(void *p);

/* One block, live or dead. */
typedef struct wrk_block {
    unsigned char *p;
    size_t size;
    uint64_t number;
    const void *made, *ended; /* who did it; `ended` is NULL for a live block */
} wrk_block;

/* All blocks by address: open addressing. */
static wrk_block *wrk_blocks;
static size_t wrk_block_room, wrk_block_count;
static uint64_t wrk_block_last;
static bool wrk_check_over; /* the report is made */
/* The dead ones, oldest first. Not an array: the program lies right behind the variables of the runtime. */
static unsigned char **wrk_kept;
static size_t wrk_kept_first, wrk_kept_count, wrk_kept_bytes;

#define WRK_CALLER __builtin_return_address(0)

_Noreturn static void wr_oom(void);
static void wr_on_segv(int sig, siginfo_t *info, void *context);

static void wrk_check_say(const char *text) { wr_write(2, text, (wr_len)strlen(text)); }
static void wrk_check_say_hex(const void *p) {
    char out[19], *at = out + 18;
    uintptr_t n = (uintptr_t)p;
    *at = 0;
    do *--at = "0123456789abcdef"[n & 15];
    while (n >>= 4);
    *--at = 'x';
    *--at = '0';
    wrk_check_say(at);
}
static void wrk_check_say_block(const wrk_block *b) {
    wrk_check_say("block ");
    wr_write_u64(2, b->number);
    wrk_check_say(" of ");
    wr_write_u64(2, b->size);
    wrk_check_say(" bytes, made by ");
    wrk_check_say_hex(b->made);
}
_Noreturn static void wrk_check_fail(const char *what, const void *caller, const wrk_block *b) {
    wr_flush();
    wrk_check_say("checked run: ");
    wrk_check_say(what);
    if (caller) {
        wrk_check_say(", by ");
        wrk_check_say_hex(caller);
    }
    if (b) {
        wrk_check_say(" (");
        wrk_check_say_block(b);
        if (b->ended) {
            wrk_check_say(", ended by ");
            wrk_check_say_hex(b->ended);
        }
        wrk_check_say(")");
    }
    wrk_check_say("\n");
    wr_flush();
    _exit(99);
}

static size_t wrk_block_home(const void *p) {
    return (size_t)((uintptr_t)p * 0x9E3779B97F4A7C15ull >> 20) & (wrk_block_room - 1);
}
static wrk_block *wrk_block_find(const void *p) {
    if (!wrk_block_room) return NULL;
    for (size_t i = wrk_block_home(p);; i = (i + 1) & (wrk_block_room - 1)) {
        if (wrk_blocks[i].p == p) return p ? &wrk_blocks[i] : NULL;
        if (!wrk_blocks[i].p) return NULL;
    }
}
static void wrk_block_put(wrk_block b) {
    size_t i = wrk_block_home(b.p);
    while (wrk_blocks[i].p) i = (i + 1) & (wrk_block_room - 1);
    wrk_blocks[i] = b;
}
/* Takes a block out of the table; what was put behind it because of it moves up. */
static void wrk_block_forget(wrk_block *b) {
    size_t mask = wrk_block_room - 1, hole = (size_t)(b - wrk_blocks);
    for (size_t i = (hole + 1) & mask; wrk_blocks[i].p; i = (i + 1) & mask) {
        if (((i - wrk_block_home(wrk_blocks[i].p)) & mask) < ((i - hole) & mask)) continue;
        wrk_blocks[hole] = wrk_blocks[i];
        hole = i;
    }
    wrk_blocks[hole].p = NULL;
    wrk_block_count--;
}

static bool wrk_filled(const unsigned char *p, size_t n, unsigned char with) {
    for (size_t i = 0; i < n; i++)
        if (p[i] != with) return false;
    return true;
}
static void wrk_block_verify(const wrk_block *b, const void *caller) {
    if (!wrk_filled(b->p - WRK_GUARD_SIZE, WRK_GUARD_SIZE, WRK_GUARD))
        wrk_check_fail("something was written in front of a block", caller, b);
    if (!wrk_filled(b->p + b->size, WRK_GUARD_SIZE, WRK_GUARD))
        wrk_check_fail("something was written behind a block", caller, b);
    if (!b->ended || wrk_filled(b->p, b->size, WRK_DEAD)) return;
    bool counted = b->size >= 4 && !wrk_filled(b->p, 4, WRK_DEAD) && wrk_filled(b->p + 4, b->size - 4, WRK_DEAD);
    wrk_check_fail(counted ? "a dead object was retained or released by the runtime" : "a dead block was changed",
                   caller, b);
}

static void *wrk_block_new(size_t size, const void *caller) {
    if (2 * (wrk_block_count + 1) > wrk_block_room) {
        wrk_block *old = wrk_blocks;
        size_t room = wrk_block_room;
        wrk_block_room = room ? 2 * room : 1 << 12;
        wrk_blocks = (wrk_block *)__real_calloc(wrk_block_room, sizeof *old);
        if (!room) wrk_kept = (unsigned char **)__real_calloc(WRK_KEPT, sizeof *wrk_kept);
        if (!wrk_blocks || !wrk_kept) wrk_check_fail("no memory for the checks", caller, NULL);
        for (size_t i = 0; i < room; i++)
            if (old[i].p) wrk_block_put(old[i]);
        __real_free(old);
    }
    unsigned char *p = size < PTRDIFF_MAX / 2 ? (unsigned char *)__real_malloc(size + 2 * WRK_GUARD_SIZE) : NULL;
    if (!p) return NULL;
    memset(p, WRK_GUARD, WRK_GUARD_SIZE);
    p += WRK_GUARD_SIZE;
    memset(p, WRK_FRESH, size);
    memset(p + size, WRK_GUARD, WRK_GUARD_SIZE);
    wrk_block_put((wrk_block){p, size, ++wrk_block_last, caller, NULL});
    wrk_block_count++;
    return p;
}

static void wrk_block_end(wrk_block *b, const void *caller) {
    if (b->ended) wrk_check_fail("a block was freed twice", caller, b);
    wrk_block_verify(b, caller);
    b->ended = caller;
    memset(b->p, WRK_DEAD, b->size);
    wrk_kept_bytes += b->size;
    wrk_kept[(wrk_kept_first + wrk_kept_count++) % WRK_KEPT] = b->p;
    while (wrk_kept_count == WRK_KEPT || wrk_kept_bytes > WRK_KEPT_BYTES) {
        unsigned char *p = wrk_kept[wrk_kept_first];
        wrk_kept_first = (wrk_kept_first + 1) % WRK_KEPT;
        wrk_kept_count--;
        b = wrk_block_find(p);
        wrk_block_verify(b, NULL);
        wrk_kept_bytes -= b->size;
        wrk_block_forget(b);
        __real_free(p - WRK_GUARD_SIZE);
    }
}

void *__wrap_malloc(size_t size) { return wrk_block_new(size, WRK_CALLER); }
void *__wrap_calloc(size_t count, size_t size) {
    size_t n;
    if (__builtin_mul_overflow(count, size, &n)) return NULL;
    void *p = wrk_block_new(n, WRK_CALLER);
    return p ? memset(p, 0, n) : NULL;
}
/* Always moves, for code that keeps the old address. */
void *__wrap_realloc(void *p, size_t size) {
    wrk_block *b = wrk_block_find(p);
    if (p && (!b || b->ended)) wrk_check_fail("a block was resized that is none", WRK_CALLER, b);
    void *q = wrk_block_new(size, WRK_CALLER);
    if (q && p) {
        b = wrk_block_find(p); /* the table may have moved */
        memcpy(q, p, size < b->size ? size : b->size);
        wrk_block_end(b, WRK_CALLER);
    }
    return q;
}
void __wrap_free(void *p) {
    wrk_block *b = wrk_block_find(p);
    if (b) wrk_block_end(b, WRK_CALLER);
    else if (!wrk_check_over) __real_free(p); /* made inside of libc */
}

/* Is it a static object of the runtime or of the program? */
static bool wrk_check_static(const void *p) {
    const Elf64_Phdr *part = (const Elf64_Phdr *)getauxval(AT_PHDR);
    uintptr_t at = (uintptr_t)p;
    for (unsigned long n = getauxval(AT_PHNUM); n; n--, part++) {
        extern char __executable_start[];
        uintptr_t base = (uintptr_t)__executable_start;
        uintptr_t start = part->p_vaddr + (part->p_vaddr < base ? base : 0);
        if (part->p_type == PT_LOAD && at >= start && at < start + part->p_memsz) return at % 4 == 0;
    }
    return false;
}
/* The count of an object, NULL for static ones. */
static wrk_half *wrk_check_count(void *p, const char *dead, const char *none, const void *caller) {
    const wrk_block *b = wrk_block_find(p);
    wrk_half *rc = (wrk_half *)p;
    if (b && b->ended) wrk_check_fail(dead, caller, b);
    if (b && wrk_filled(b->p, 4, WRK_FRESH)) wrk_check_fail("the count of an object was never set", caller, b);
    if (!b && (!wrk_check_static(p) || !(*rc & WR_IMMORTAL))) wrk_check_fail(none, caller, NULL);
    return *rc & WR_IMMORTAL ? NULL : rc;
}
static void wrk_check_retain(void *p, const void *caller) {
    wrk_half *rc = wrk_check_count(p, "retain of a dead object", "retain of something that is no object", caller);
    if (rc && (*rc)++ == 0) wrk_check_fail("retain of an object whose count is 0", caller, wrk_block_find(p));
}
static bool wrk_check_release(void *p, const void *caller) {
    wrk_half *rc = wrk_check_count(p, "release of a dead object", "release of something that is no object", caller);
    if (rc && *rc == 0) wrk_check_fail("release of an object whose count is 0", caller, wrk_block_find(p));
    return rc && --*rc == 0;
}

/* The runtime counts through the checks, too. */
#undef WR_RETAIN_RC
#define WR_RETAIN_RC(rc) wrk_check_retain(&(rc), WRK_CALLER)
static wr_str *wrk_check_str_retain(wr_str *s, const void *caller) {
    wrk_check_retain(s, caller);
    return s;
}
static void wrk_check_str_release(wr_str *s, const void *caller) {
    if (s && wrk_check_release(s, caller)) wr_str_free(s);
}
#define wr_str_retain(s) wrk_check_str_retain(s, WRK_CALLER)
#define wr_str_release(s) wrk_check_str_release(s, WRK_CALLER)

/* Always empty. Code that takes blocks from here does not go through the checks. */
static wr_free_node *wr_free_lists[WR_CLASS_COUNT] __attribute__((unused));

static WR_NOINLINE void *wrk_checked_alloc(size_t size) {
    void *p = wrk_block_new(size, WRK_CALLER);
    if (!p) wr_oom();
    wr_live_objects++;
    return p;
}
static WR_NOINLINE void wrk_checked_free(void *p, size_t size) {
    if (!p) return;
    wrk_block *b = wrk_block_find(p);
    if (!b) wrk_check_fail("something was freed that is no block", WRK_CALLER, NULL);
    /* The runtime asks libc for one byte when a block has none. */
    if (b->size != size && !(b->size == 1 && !size) && !b->ended)
        wrk_check_fail("a block was freed with the wrong size", WRK_CALLER, b);
    wrk_block_end(b, WRK_CALLER);
    wr_live_objects--;
}
static WR_NOINLINE void wrk_checked_retain(void *p) {
    if (p) wrk_check_retain(p, WRK_CALLER);
}
static WR_NOINLINE bool wrk_checked_release(void *p) { return p && wrk_check_release(p, WRK_CALLER); }

/* A wrong address. Whoever reads a dead or fresh pointer ends here. */
static void wrk_check_on_signal(int sig, siginfo_t *info, void *context) {
    if (sig == SIGSEGV || sig == SIGBUS) wr_on_segv(sig, info, context); /* does not return when the stack is full */
    char what[] = "signal 00 (a dead or uninitialised object?)";
    what[7] = (char)('0' + sig / 10);
    what[8] = (char)('0' + sig % 10);
    wrk_check_fail(what, (const void *)((ucontext_t *)context)->uc_mcontext.gregs[REG_RIP], NULL);
}

static int wrk_by_number(const void *a, const void *b) {
    uint64_t x = ((const wrk_block *)a)->number, y = ((const wrk_block *)b)->number;
    return (x > y) - (x < y);
}
/* Lists the blocks that nobody has freed, and looks whether the dead ones are as they were. Runs at every normal end of
 * the process. */
static void wrk_check_end(void) {
    size_t n = 0;
    for (size_t i = 0; i < wrk_block_room; i++) {
        if (!wrk_blocks[i].p) continue;
        wrk_block_verify(&wrk_blocks[i], NULL);
        if (!wrk_blocks[i].ended) wrk_blocks[n++] = wrk_blocks[i];
    }
    wrk_block_room = 0; /* it is no table any more */
    wrk_check_over = true;
    if (wr_live_objects <= 0 || !getenv("WRK_LEAKS")) return;
    qsort(wrk_blocks, n, sizeof *wrk_blocks, wrk_by_number);
    for (const wrk_block *b = wrk_blocks; b < wrk_blocks + n; b++) {
        wrk_check_say("  ");
        wrk_check_say_block(b);
        if (b->size >= 4) {
            wrk_check_say(", count ");
            wr_write_u64(2, *(const uint32_t *)(const void *)b->p);
        }
        wrk_check_say("\n");
    }
    wr_flush();
}

/* Called at the start of main. */
static void wrk_check_start(void) {
    struct sigaction sa;
    memset(&sa, 0, sizeof sa);
    sa.sa_sigaction = wrk_check_on_signal;
    sa.sa_flags = SA_SIGINFO | SA_ONSTACK;
    sigemptyset(&sa.sa_mask);
    static const int signals[] = {SIGSEGV, SIGBUS, SIGILL, SIGFPE};
    for (size_t i = 0; i < sizeof signals / sizeof *signals; i++) sigaction(signals[i], &sa, NULL);
    atexit(wrk_check_end);
}

#endif /* WEAR_KILAT_CHECK_H */
