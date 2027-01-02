/* WeaR runtime for native and wasm: implementation of wear_rt.h.
 *
 * Appended to the generated program after wear_rt.h, wear_obj.h and the program itself; it does not
 * include wear_rt.h so that the result is one self-contained file.
 *
 * Building
 *   POSIX    cc -O2 prog.c -lm
 *   Windows  link with a bigger stack: -Wl,--stack,67108864 (MinGW) or /STACK:67108864 (MSVC, clang).
 *            Needs shell32 and advapi32, which both tool chains link by default.
 *   wasm     clang --target=wasm32 -DWR_WASM -O2 -nostdlib -ffreestanding -mbulk-memory
 *              -Wl,--no-entry -Wl,--stack-first -Wl,-z,stack-size=1048576 -Wl,--export-memory
 *              -Wl,--export=__stack_pointer
 *            With --stack-first an overflow of the C stack traps instead of overwriting data; the
 *            exported stack pointer lets the loader tell this trap from others.
 *
 * Deep recursion: the main thread of a Linux process gets its stack limit from RLIMIT_STACK, but the
 * kernel checks the current limit at every growth of the stack, not the one from the start of the
 * process. Raising the soft limit in wr_rt_init therefore works at once. The kernel keeps at least
 * 128 MiB of address space free below the stack, so WR_STACK_SIZE stays a little below that.
 * macOS extends the mapping inside setrlimit (hard limit 64 MiB). Windows fixes the size at link time.
 */

/* ---------------------------------------------------------------------------- system headers */

#if defined(_WIN32)
#ifndef WIN32_LEAN_AND_MEAN
#define WIN32_LEAN_AND_MEAN
#endif
#ifndef NOMINMAX
#define NOMINMAX
#endif
#include <windows.h>
#include <shellapi.h>
#include <errno.h>
#include <stdlib.h>
#include <stdio.h>
#include <string.h>
#include <math.h>
#if defined(_MSC_VER)
#pragma comment(lib, "shell32.lib")
#pragma comment(lib, "advapi32.lib")
#endif
#elif !defined(WR_WASM)
#include <dirent.h>
#include <errno.h>
#include <fcntl.h>
#include <math.h>
#include <poll.h>
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/resource.h>
#include <sys/stat.h>
#include <sys/types.h>
#include <time.h>
#include <unistd.h>
#endif

#if defined(__clang__)
#define WR_NO_BUILTIN(name) __attribute__((no_builtin(name)))
#else
#define WR_NO_BUILTIN(name)
#endif

/* ------------------------------------------------------------------------ memory primitives */

WR_INLINE uint64_t wr_load64(const void *p) { uint64_t v; memcpy(&v, p, 8); return v; }
WR_INLINE uint32_t wr_load32(const void *p) { uint32_t v; memcpy(&v, p, 4); return v; }
WR_INLINE void wr_store64(void *p, uint64_t v) { memcpy(p, &v, 8); }
WR_INLINE void wr_store32(void *p, uint32_t v) { memcpy(p, &v, 4); }

#define WR_ONES 0x0101010101010101ull
#define WR_HIGHS 0x8080808080808080ull

#if defined(WR_WASM)

/* clang turns loops that look like memcpy into calls of memcpy, which would recurse here. */
WR_NO_BUILTIN("memcpy") void *memcpy(void *restrict dst, const void *restrict src, size_t n) {
    unsigned char *d = (unsigned char *)dst;
    const unsigned char *s = (const unsigned char *)src;
#if defined(__wasm_bulk_memory__)
    /* The instruction has a fixed cost that is higher than that of a short loop. */
    if (n >= 128) {
        __asm__ volatile("local.get %0\nlocal.get %1\nlocal.get %2\nmemory.copy 0, 0" : : "r"(d), "r"(s), "r"(n)
                         : "memory");
        return dst;
    }
#endif
    while (n >= 8) {
        __builtin_memcpy(d, s, 8);
        d += 8;
        s += 8;
        n -= 8;
    }
    while (n--) *d++ = *s++;
    return dst;
}

WR_NO_BUILTIN("memmove") void *memmove(void *dst, const void *src, size_t n) {
    unsigned char *d = (unsigned char *)dst;
    const unsigned char *s = (const unsigned char *)src;
    if ((uintptr_t)d - (uintptr_t)s >= n) return memcpy(dst, src, n); /* no overlap ahead of the reads */
#if defined(__wasm_bulk_memory__)
    if (n >= 128) {
        __asm__ volatile("local.get %0\nlocal.get %1\nlocal.get %2\nmemory.copy 0, 0" : : "r"(d), "r"(s), "r"(n)
                         : "memory");
        return dst;
    }
#endif
    while (n >= 8) {
        n -= 8;
        uint64_t v;
        __builtin_memcpy(&v, s + n, 8);
        __builtin_memcpy(d + n, &v, 8);
    }
    while (n) {
        n--;
        d[n] = s[n];
    }
    return dst;
}

WR_NO_BUILTIN("memset") void *memset(void *dst, int c, size_t n) {
    unsigned char *d = (unsigned char *)dst;
#if defined(__wasm_bulk_memory__)
    if (n >= 128) {
        __asm__ volatile("local.get %0\nlocal.get %1\nlocal.get %2\nmemory.fill 0" : : "r"(d), "r"(c), "r"(n)
                         : "memory");
        return dst;
    }
#endif
    uint64_t v = WR_ONES * (unsigned char)c;
    while (n >= 8) {
        __builtin_memcpy(d, &v, 8);
        d += 8;
        n -= 8;
    }
    while (n--) *d++ = (unsigned char)c;
    return dst;
}

WR_NO_BUILTIN("memcmp") int memcmp(const void *a, const void *b, size_t n) {
    const unsigned char *x = (const unsigned char *)a, *y = (const unsigned char *)b;
    while (n >= 8) {
        uint64_t v, w;
        __builtin_memcpy(&v, x, 8);
        __builtin_memcpy(&w, y, 8);
        if (v != w) {
            v = __builtin_bswap64(v);
            w = __builtin_bswap64(w);
            return v < w ? -1 : 1;
        }
        x += 8;
        y += 8;
        n -= 8;
    }
    for (; n; n--, x++, y++)
        if (*x != *y) return *x < *y ? -1 : 1;
    return 0;
}

WR_NO_BUILTIN("strlen") size_t strlen(const char *s) {
    size_t n = 0;
    while (s[n]) n++;
    return n;
}

/* First occurrence of byte c in p[0..n), or NULL. */
static const char *wr_memchr(const char *p, char c, size_t n) {
    uint64_t pat = WR_ONES * (unsigned char)c;
    while (n >= 8) {
        uint64_t x = wr_load64(p) ^ pat;
        uint64_t z = (x - WR_ONES) & ~x & WR_HIGHS; /* the lowest set bit marks the first zero byte */
        if (z) return p + (__builtin_ctzll(z) >> 3);
        p += 8;
        n -= 8;
    }
    for (; n; n--, p++)
        if (*p == c) return p;
    return NULL;
}

#else

WR_INLINE const char *wr_memchr(const char *p, char c, size_t n) {
    return (const char *)memchr(p, (unsigned char)c, n);
}

#endif

/* memcpy for lengths that are usually small: avoids the call for up to 16 bytes. */
WR_INLINE void wr_copy(char *restrict dst, const char *restrict src, size_t n) {
    if (n > 16) {
        memcpy(dst, src, n);
    } else if (n >= 8) {
        uint64_t a = wr_load64(src), b = wr_load64(src + n - 8);
        wr_store64(dst, a);
        wr_store64(dst + n - 8, b);
    } else if (n >= 4) {
        uint32_t a = wr_load32(src), b = wr_load32(src + n - 4);
        wr_store32(dst, a);
        wr_store32(dst + n - 4, b);
    } else if (n) {
        char a = src[0], b = src[n >> 1], c = src[n - 1];
        dst[0] = a;
        dst[n >> 1] = b;
        dst[n - 1] = c;
    }
}

/* ----------------------------------------------------------------------------------- panics */

_Noreturn static void wr_sys_exit(int code);

_Noreturn static WR_NOINLINE void wr_panic(const char *msg, wr_loc loc) {
    wr_flush();
    wr_write(2, "panic: ", 7);
    wr_write(2, msg, (wr_len)strlen(msg));
    if (loc && wr_site && memcmp(wr_files[loc >> 20], "<std>", 5) == 0) loc = wr_site;
    if (loc) {
        char num[WR_INT_BUF];
        const char *file = wr_files[loc >> 20];
        int n = wr_fmt_u64(num, loc & 0xFFFFF);
        wr_write(2, "\n  at ", 6);
        wr_write(2, file, (wr_len)strlen(file));
        wr_write(2, ":", 1);
        wr_write(2, num, n);
    }
    wr_write(2, "\n", 1);
    wr_sys_exit(101);
}

static char *wr_put(char *p, const char *text) {
    size_t n = strlen(text);
    memcpy(p, text, n);
    return p + n;
}

_Noreturn static WR_NOINLINE void wr_panic_index(int64_t index, int64_t len, wr_loc loc) {
    char msg[2 * WR_INT_BUF + 48];
    char *p = wr_put(msg, "index out of range: index ");
    p += wr_fmt_i64(p, index);
    p = wr_put(p, ", length ");
    p += wr_fmt_i64(p, len);
    *p = 0;
    wr_panic(msg, loc);
}

_Noreturn static WR_NOINLINE void wr_oom(void) { wr_panic("out of memory", 0); }

/* -------------------------------------------------------------------------------- allocator */

#if defined(WR_WASM)
#define WR_OWN_HEAP 1
extern unsigned char __heap_base;
WR_INLINE char *wr_heap_first(void) { return (char *)&__heap_base; }
WR_INLINE size_t wr_mem_pages(void) { return __builtin_wasm_memory_size(0); }
/* Returns false when the memory limit is reached. */
WR_INLINE bool wr_mem_grow(size_t pages) { return __builtin_wasm_memory_grow(0, pages) != (size_t)-1; }
WR_INLINE char *wr_mem_end(void) { return (char *)(wr_mem_pages() << 16); }
#endif

#if defined(WR_OWN_HEAP)

/* Heap for wasm, where memory.grow is all there is: a two-level segregated fit allocator. Every block has
 * a header with its size and the block before it in memory, so that neighbours merge when they are
 * freed. Allocation and release take constant time. A region ends with a header of size 0 that
 * counts as in use. (Tests also run it natively on top of a simulated memory.) */
typedef struct wr_blk {
    struct wr_blk *before; /* physical neighbour, NULL for the first block of a region */
    size_t size;           /* bytes after the header; bit 0: free */
    struct wr_blk *next, *prev; /* free blocks only */
} __attribute__((may_alias)) wr_blk;

#define WR_BLK_HDR offsetof(wr_blk, next)
#define WR_BLK_MIN (sizeof(wr_blk) - WR_BLK_HDR)
#define WR_BLK_LEVELS (sizeof(size_t) * 8)

static wr_blk *wr_bins[WR_BLK_LEVELS][16];
static uint64_t wr_bin_levels;
static uint32_t wr_bin_steps[WR_BLK_LEVELS];
static wr_blk *wr_heap_last; /* the end marker of the newest region */
static char *wr_heap_end;

WR_INLINE size_t wr_blk_size(const wr_blk *b) { return b->size & ~(size_t)7; }
WR_INLINE bool wr_blk_is_free(const wr_blk *b) { return b->size & 1; }
WR_INLINE char *wr_blk_data(wr_blk *b) { return (char *)b + WR_BLK_HDR; }
WR_INLINE wr_blk *wr_blk_of(void *p) { return (wr_blk *)(void *)((char *)p - WR_BLK_HDR); }
WR_INLINE wr_blk *wr_blk_after(wr_blk *b) { return (wr_blk *)(void *)(wr_blk_data(b) + wr_blk_size(b)); }

/* 16 linear steps between two powers of two. */
WR_INLINE void wr_bin_of(size_t size, unsigned *level, unsigned *step) {
    unsigned l = 63u - (unsigned)__builtin_clzll((uint64_t)size | 1);
    *level = l;
    *step = l >= 4 ? (unsigned)(size >> (l - 4)) & 15 : 0;
}

static void wr_blk_insert(wr_blk *b) {
    unsigned l, s;
    wr_bin_of(wr_blk_size(b), &l, &s);
    b->size |= 1;
    b->prev = NULL;
    b->next = wr_bins[l][s];
    if (b->next) b->next->prev = b;
    wr_bins[l][s] = b;
    wr_bin_levels |= 1ull << l;
    wr_bin_steps[l] |= 1u << s;
}

static void wr_blk_remove(wr_blk *b) {
    unsigned l, s;
    wr_bin_of(wr_blk_size(b), &l, &s);
    if (b->next) b->next->prev = b->prev;
    if (b->prev) {
        b->prev->next = b->next;
    } else if (!(wr_bins[l][s] = b->next)) {
        wr_bin_steps[l] &= ~(1u << s);
        if (!wr_bin_steps[l]) wr_bin_levels &= ~(1ull << l);
    }
    b->size &= ~(size_t)1;
}

/* Merges a block that is in no bin with its free neighbours and puts it into a bin. */
static void wr_blk_release(wr_blk *b) {
    wr_blk *n = wr_blk_after(b);
    if (wr_blk_is_free(n)) {
        wr_blk_remove(n);
        b->size += WR_BLK_HDR + wr_blk_size(n);
        n = wr_blk_after(b);
    }
    if (b->before && wr_blk_is_free(b->before)) {
        wr_blk *p = b->before;
        wr_blk_remove(p);
        p->size += WR_BLK_HDR + wr_blk_size(b);
        b = p;
    }
    n->before = b;
    wr_blk_insert(b);
}

/* Cuts the block (in no bin) to `size` bytes when the rest is big enough to be useful. */
static void wr_blk_trim(wr_blk *b, size_t size) {
    size_t have = wr_blk_size(b);
    if (have - size < WR_BLK_HDR + WR_BLK_MIN + 16) return;
    b->size = size;
    wr_blk *rest = wr_blk_after(b);
    rest->before = b;
    rest->size = have - size - WR_BLK_HDR;
    wr_blk_after(rest)->before = rest;
    wr_blk_release(rest);
}

/* Makes the memory after the end marker available: at least `need` bytes in one free block. */
static bool wr_heap_grow(size_t need) {
    if (need > SIZE_MAX / 2 - (1u << 20)) return false;
    if (!wr_heap_end) { /* what the linker left after the static data */
        char *first = (char *)(((uintptr_t)wr_heap_first() + 15) & ~(uintptr_t)15);
        char *end = wr_mem_end();
        if (end - first < (ptrdiff_t)(4 * sizeof(wr_blk))) {
            if (!wr_mem_grow(1)) return false;
            end = wr_mem_end();
        }
        wr_blk *b = (wr_blk *)(void *)first;
        b->before = NULL;
        b->size = (size_t)(end - first) - 2 * WR_BLK_HDR;
        wr_heap_last = wr_blk_after(b);
        wr_heap_last->before = b;
        wr_heap_last->size = 0;
        wr_heap_end = end;
        wr_blk_insert(b);
        if (wr_blk_size(b) >= need) return true;
    }
    size_t bytes = need + 2 * WR_BLK_HDR;
    wr_blk *last = wr_heap_last->before;
    if (last && wr_blk_is_free(last)) {
        size_t have = wr_blk_size(last);
        bytes = need > have ? need - have + 2 * WR_BLK_HDR : 2 * WR_BLK_HDR;
    }
    /* Growing by a fraction of the current size keeps the number of calls logarithmic. */
    size_t pages = (bytes + 0xFFFF) >> 16, now = wr_mem_pages(), extra = now / 8;
    char *start = wr_mem_end();
    if (extra > 256) extra = 256;
    if (pages >= extra || !wr_mem_grow(extra)) {
        if (!wr_mem_grow(pages)) return false;
    }
    char *end = wr_mem_end();
    if (start == wr_heap_end) { /* the end marker becomes the header of the new block */
        wr_blk *b = wr_heap_last;
        b->size = (size_t)(end - start) - WR_BLK_HDR;
        wr_heap_last = wr_blk_after(b);
        wr_heap_last->before = b;
        wr_heap_last->size = 0;
        wr_heap_end = end;
        wr_blk_release(b);
    } else { /* the host grew the memory for its own use: start a new region */
        wr_blk *b = (wr_blk *)(void *)start;
        b->before = NULL;
        b->size = (size_t)(end - start) - 2 * WR_BLK_HDR;
        wr_heap_last = wr_blk_after(b);
        wr_heap_last->before = b;
        wr_heap_last->size = 0;
        wr_heap_end = end;
        wr_blk_insert(b);
    }
    return true;
}

static void wr_pages_reclaim(void);

static wr_blk *wr_blk_find(size_t size) {
    unsigned l, s;
    wr_bin_of(size, &l, &s);
    /* Blocks in the bin of `size` itself may be too small: look at a few of them. */
    wr_blk *b = wr_bins[l][s];
    for (int tries = 16; b && tries; b = b->next, tries--)
        if (wr_blk_size(b) >= size) return b;
    uint32_t steps = wr_bin_steps[l] & (uint32_t)(0xFFFEu << s);
    if (!steps) {
        uint64_t levels = l + 1 < 64 ? wr_bin_levels & (~0ull << (l + 1)) : 0;
        if (!levels) return NULL;
        l = (unsigned)__builtin_ctzll(levels);
        steps = wr_bin_steps[l];
    }
    return wr_bins[l][__builtin_ctz(steps)];
}

/* `align` is 0 or a power of two. NULL when the memory is exhausted. */
static void *wr_big_alloc(size_t size, size_t align) {
    if (size > SIZE_MAX / 2 - (1u << 20)) return NULL;
    size = (size + 7) & ~(size_t)7;
    if (size < WR_BLK_MIN) size = WR_BLK_MIN;
    size_t gap = WR_BLK_HDR + WR_BLK_MIN; /* smallest distance that can be turned into a block */
    size_t need = align ? size + align + gap : size;
    wr_blk *b = wr_blk_find(need);
    if (!b) {
        if (!align) wr_pages_reclaim();
        if (!(b = wr_blk_find(need))) {
            if (!wr_heap_grow(need) || !(b = wr_blk_find(need))) return NULL;
        }
    }
    wr_blk_remove(b);
    if (align) {
        uintptr_t at = (uintptr_t)wr_blk_data(b);
        uintptr_t want = (at + align - 1) & ~(uintptr_t)(align - 1);
        if (want != at) {
            if (want - at < gap) want += align;
            /* Cut off the front so that the data of the second block starts at `want`. */
            size_t total = wr_blk_size(b);
            size_t front = (size_t)(want - at) - WR_BLK_HDR;
            b->size = front;
            wr_blk *c = wr_blk_after(b);
            c->before = b;
            c->size = total - front - WR_BLK_HDR;
            wr_blk_after(c)->before = c;
            wr_blk_release(b);
            b = c;
        }
    }
    wr_blk_trim(b, size);
    return wr_blk_data(b);
}

static void wr_big_free(void *p) { wr_blk_release(wr_blk_of(p)); }

static void *wr_big_realloc(void *p, size_t new_size) {
    if (new_size > SIZE_MAX / 2 - (1u << 20)) return NULL;
    new_size = (new_size + 7) & ~(size_t)7;
    wr_blk *b = wr_blk_of(p);
    size_t have = wr_blk_size(b);
    if (new_size > have) {
        /* A block at the end of the heap grows with the memory, without a copy. */
        wr_blk *n = wr_blk_after(b);
        size_t next = wr_blk_is_free(n) ? WR_BLK_HDR + wr_blk_size(n) : 0;
        if (have + next < new_size && (n == wr_heap_last || (next && wr_blk_after(n) == wr_heap_last))) {
            if (!wr_heap_grow(new_size - have)) return NULL;
            n = wr_blk_after(b);
            next = wr_blk_is_free(n) ? WR_BLK_HDR + wr_blk_size(n) : 0;
        }
        if (have + next < new_size) {
            void *q = wr_big_alloc(new_size, 0);
            if (!q) return NULL;
            memcpy(q, p, have);
            wr_big_free(p);
            return q;
        }
        wr_blk_remove(n);
        b->size = have + next;
        wr_blk_after(b)->before = b;
    }
    wr_blk_trim(b, new_size);
    return p;
}

#elif !defined(WR_LIBC_MALLOC)
WR_INLINE void *wr_big_alloc(size_t size, size_t align) { (void)align; return malloc(size); }
WR_INLINE void wr_big_free(void *p) { free(p); }
WR_INLINE void *wr_big_realloc(void *p, size_t new_size) { return realloc(p, new_size); }
#endif

#if defined(WR_LIBC_MALLOC)

static void *wr_alloc_any(size_t size) {
    void *p = malloc(size ? size : 1);
    if (!p) wr_oom();
    WR_COUNT_LIVE(1);
    return p;
}
static void wr_free_any(void *p, size_t size) {
    (void)size;
    if (p) WR_COUNT_LIVE(-1);
    free(p);
}
static void *wr_alloc_refill(unsigned cls) { (void)cls; return NULL; }
static void *wr_realloc(void *p, size_t old_size, size_t new_size) {
    (void)old_size;
    if (!p) return wr_alloc_any(new_size);
    p = realloc(p, new_size ? new_size : 1);
    if (!p) wr_oom();
    return p;
}
WR_INLINE size_t wr_good_size(size_t size) { return size; }

#else

/* Small blocks. A page belongs to one size class and is cut into blocks as they are needed. Free
 * blocks of a class form one list over all pages, which makes both operations minimal; only when more
 * pages are needed, wr_pages_reclaim looks for pages whose blocks are all free and makes them
 * available to every class again. */
#if defined(WR_OWN_HEAP)
#define WR_PAGE_ALIGN 16384u
#define WR_PAGE_SIZE (WR_PAGE_ALIGN - WR_BLK_HDR) /* leaves room for the header of the next block */
#else
#define WR_PAGE_ALIGN 32768u
#define WR_PAGE_SIZE WR_PAGE_ALIGN
#endif

typedef struct wr_page {
    struct wr_page *next; /* all pages in use, or the pool of empty pages */
    unsigned cls;
    unsigned carved; /* blocks cut so far */
    unsigned nfree;  /* the rest is only used inside wr_pages_reclaim */
    wr_free_node *first, *last;
} __attribute__((may_alias)) wr_page;
#define WR_PAGE_HDR 48 /* the blocks start here */

static const uint16_t wr_class_size[WR_CLASS_COUNT] = {
    8,   16,  24,  32,  40,  48,  56,  64,  72,  80,  88,  96,  104, 112, 120, 128, 144, 160, 176,  192,
    208, 224, 240, 256, 288, 320, 352, 384, 416, 448, 480, 512, 576, 640, 704, 768, 832, 896, 960, 1024,
};

/* The part of the newest page of a class that was not cut yet. */
static struct { char *cur, *end; wr_page *page; } wr_carve[WR_CLASS_COUNT];
static wr_page *wr_pages_used, *wr_pages_empty;
static size_t wr_pages_total;  /* in use */
static size_t wr_pages_taken;  /* since the last wr_pages_reclaim */

#define WR_PAGE_OF(p) ((wr_page *)(void *)((uintptr_t)(p) & ~(uintptr_t)(WR_PAGE_ALIGN - 1)))

static void wr_page_recycle(wr_page *pg) {
#if defined(WR_OWN_HEAP)
    wr_big_free(pg);
#else
    pg->next = wr_pages_empty;
    wr_pages_empty = pg;
#endif
}

/* The work is proportional to the number of free blocks. Doing it only after the number of pages
 * grew by a quarter keeps the cost per allocation constant and the waste below one third. */
static void wr_pages_reclaim(void) {
    if (wr_pages_taken < 16 || wr_pages_taken * 4 < wr_pages_total) return;
    wr_pages_taken = 0;
    for (wr_page *pg = wr_pages_used; pg; pg = pg->next) pg->nfree = 0;
    /* Move the free blocks to a list for each page. */
    for (unsigned c = 0; c < WR_CLASS_COUNT; c++) {
        for (wr_free_node *n = wr_free_lists[c], *next; n; n = next) {
            next = n->next;
            wr_page *pg = WR_PAGE_OF(n);
            if (!pg->nfree++) {
                pg->last = n;
                n->next = NULL;
            } else {
                n->next = pg->first;
            }
            pg->first = n;
        }
        wr_free_lists[c] = NULL;
        wr_page *pg = wr_carve[c].page;
        if (pg && pg->nfree == pg->carved) { /* will be given away below */
            wr_carve[c].cur = wr_carve[c].end = NULL;
            wr_carve[c].page = NULL;
        }
    }
    /* Join the lists again without the blocks of empty pages. As a welcome side effect, objects that are
     * allocated one after another will again be neighbours in memory. */
    wr_page **link = &wr_pages_used;
    for (wr_page *pg = wr_pages_used, *next; pg; pg = next) {
        next = pg->next;
        if (pg->nfree == pg->carved) {
            wr_pages_total--;
            wr_page_recycle(pg);
            continue;
        }
        if (pg->nfree) {
            pg->last->next = wr_free_lists[pg->cls];
            wr_free_lists[pg->cls] = pg->first;
        }
        *link = pg;
        link = &pg->next;
    }
    *link = NULL;
}

static wr_page *wr_page_new(void) {
    if (!wr_pages_empty) wr_pages_reclaim();
#if defined(WR_OWN_HEAP)
    wr_page *pg = (wr_page *)wr_big_alloc(WR_PAGE_SIZE, WR_PAGE_ALIGN);
    if (!pg) wr_oom();
#else
    if (!wr_pages_empty) {
        static size_t chunk = 8; /* pages per request, grows with the program */
        char *raw = (char *)malloc((chunk + 1) * WR_PAGE_ALIGN);
        if (!raw && chunk > 1) raw = (char *)malloc(((chunk = 1) + 1) * WR_PAGE_ALIGN);
        if (!raw) wr_oom();
        raw += (WR_PAGE_ALIGN - ((uintptr_t)raw & (WR_PAGE_ALIGN - 1))) & (WR_PAGE_ALIGN - 1);
        for (size_t i = chunk; i--;) wr_page_recycle((wr_page *)(void *)(raw + i * WR_PAGE_ALIGN));
        if (chunk < 64) chunk *= 2;
    }
    wr_page *pg = wr_pages_empty;
    wr_pages_empty = pg->next;
#endif
    pg->next = wr_pages_used;
    wr_pages_used = pg;
    wr_pages_total++;
    wr_pages_taken++;
    return pg;
}

/* The free list of the class is empty: cuts a few blocks from the current page. */
static WR_NOINLINE void *wr_alloc_refill(unsigned cls) {
    size_t size = wr_class_size[cls];
    if ((size_t)(wr_carve[cls].end - wr_carve[cls].cur) < size) {
        wr_page *pg = wr_page_new();
        pg->cls = cls;
        pg->carved = 0;
        wr_carve[cls].page = pg;
        wr_carve[cls].cur = (char *)pg + WR_PAGE_HDR;
        wr_carve[cls].end = (char *)pg + WR_PAGE_SIZE;
    }
    char *first = wr_carve[cls].cur;
    size_t n = (size_t)(wr_carve[cls].end - first) / size, batch = 2048 / size;
    if (n > batch) n = batch;
    wr_carve[cls].cur = first + n * size;
    wr_carve[cls].page->carved += (unsigned)n;
    wr_free_node *list = NULL;
    for (size_t i = n; --i;) {
        wr_free_node *b = (wr_free_node *)(void *)(first + i * size);
        b->next = list;
        list = b;
    }
    wr_free_lists[cls] = list;
    return first;
}

static void *wr_alloc_any(size_t size) {
    WR_COUNT_LIVE(1);
    if (WR_LIKELY(size <= WR_SMALL_MAX)) {
        unsigned cls = wr_size_class(size);
        wr_free_node *p = wr_free_lists[cls];
        if (WR_UNLIKELY(!p)) return wr_alloc_refill(cls);
        wr_free_lists[cls] = p->next;
        return p;
    }
    void *p = wr_big_alloc(size, 0);
    if (WR_UNLIKELY(!p)) wr_oom();
    return p;
}

static void wr_free_any(void *p, size_t size) {
    if (!p) return;
    WR_COUNT_LIVE(-1);
    if (WR_LIKELY(size <= WR_SMALL_MAX)) {
        unsigned cls = wr_size_class(size);
        wr_free_node *n = (wr_free_node *)p;
        n->next = wr_free_lists[cls];
        wr_free_lists[cls] = n;
    } else {
        wr_big_free(p);
    }
}

static void *wr_realloc(void *p, size_t old_size, size_t new_size) {
    if (!p) return wr_alloc_any(new_size);
    if (old_size > WR_SMALL_MAX && new_size > WR_SMALL_MAX) {
        p = wr_big_realloc(p, new_size);
        if (!p) wr_oom();
        return p;
    }
    if (old_size <= WR_SMALL_MAX && new_size <= WR_SMALL_MAX && wr_size_class(old_size) == wr_size_class(new_size))
        return p;
    void *q = wr_alloc_any(new_size);
    memcpy(q, p, old_size < new_size ? old_size : new_size);
    wr_free_any(p, old_size);
    return q;
}

/* The size that an allocation of `size` bytes really occupies. */
WR_INLINE size_t wr_good_size(size_t size) {
    return size <= WR_SMALL_MAX ? wr_class_size[wr_size_class(size)] : (size + 7) & ~(size_t)7;
}

#endif

/* -------------------------------------------------------------------------------------- UTF-8 */

WR_INLINE bool wr_is_cont(char c) { return ((unsigned char)c & 0xC0) == 0x80; }

/* Number of bytes in x that start a code point. */
WR_INLINE unsigned wr_word_leads(uint64_t x) {
    uint64_t cont = (x >> 7) & ~(x >> 6) & WR_ONES;
    return 8 - (unsigned)((cont * WR_ONES) >> 56);
}

/* Code points in valid UTF-8. */
static int64_t wr_utf8_count(const char *p, int64_t n) {
    int64_t c = 0;
    for (; n >= 8; p += 8, n -= 8) c += wr_word_leads(wr_load64(p));
    for (; n; p++, n--) c += !wr_is_cont(*p);
    return c;
}

/* Length of the character that starts with this byte of valid UTF-8. */
WR_INLINE int wr_utf8_len(char lead) {
    unsigned char c = (unsigned char)lead;
    return c < 0x80 ? 1 : c < 0xE0 ? 2 : c < 0xF0 ? 3 : 4;
}

static int64_t wr_utf8_decode(const char *s) {
    const unsigned char *p = (const unsigned char *)s;
    if (p[0] < 0x80) return p[0];
    if (p[0] < 0xE0) return (p[0] & 0x1F) << 6 | (p[1] & 0x3F);
    if (p[0] < 0xF0) return (p[0] & 0x0F) << 12 | (p[1] & 0x3F) << 6 | (p[2] & 0x3F);
    return (p[0] & 0x07) << 18 | (p[1] & 0x3F) << 12 | (p[2] & 0x3F) << 6 | (p[3] & 0x3F);
}

static int wr_utf8_encode(char *out, uint32_t cp) {
    if (cp < 0x80) {
        out[0] = (char)cp;
        return 1;
    }
    if (cp < 0x800) {
        out[0] = (char)(0xC0 | cp >> 6);
        out[1] = (char)(0x80 | (cp & 0x3F));
        return 2;
    }
    if (cp < 0x10000) {
        out[0] = (char)(0xE0 | cp >> 12);
        out[1] = (char)(0x80 | (cp >> 6 & 0x3F));
        out[2] = (char)(0x80 | (cp & 0x3F));
        return 3;
    }
    out[0] = (char)(0xF0 | cp >> 18);
    out[1] = (char)(0x80 | (cp >> 12 & 0x3F));
    out[2] = (char)(0x80 | (cp >> 6 & 0x3F));
    out[3] = (char)(0x80 | (cp & 0x3F));
    return 4;
}

/* Reads one character of possibly invalid text (n > 0 bytes). Returns the number of bytes; *ok is false
 * for the longest prefix of a valid sequence, which decoders replace with one U+FFFD (this is what
 * TextDecoder and Python do, too). */
static int wr_utf8_check(const char *s, int64_t n, bool *ok) {
    const unsigned char *p = (const unsigned char *)s;
    unsigned lo = 0x80, hi = 0xBF;
    int len;
    *ok = true;
    if (p[0] < 0x80) return 1;
    if (p[0] >= 0xC2 && p[0] <= 0xDF) {
        len = 2;
    } else if (p[0] >= 0xE0 && p[0] <= 0xEF) {
        len = 3;
        if (p[0] == 0xE0) lo = 0xA0;
        if (p[0] == 0xED) hi = 0x9F; /* surrogates */
    } else if (p[0] >= 0xF0 && p[0] <= 0xF4) {
        len = 4;
        if (p[0] == 0xF0) lo = 0x90;
        if (p[0] == 0xF4) hi = 0x8F;
    } else {
        *ok = false;
        return 1;
    }
    for (int i = 1; i < len; i++) {
        if (i >= n || p[i] < lo || p[i] > hi) {
            *ok = false;
            return i;
        }
        lo = 0x80;
        hi = 0xBF;
    }
    return len;
}

/* Checks the text; returns the number of code points (after replacement) and the number of bad sequences. */
static int64_t wr_utf8_scan(const char *p, int64_t n, int64_t *bad, int64_t *bad_bytes) {
    int64_t cps = 0, i = 0;
    *bad = *bad_bytes = 0;
    while (i < n) {
        if (n - i >= 8 && !(wr_load64(p + i) & WR_HIGHS)) {
            i += 8;
            cps += 8;
            continue;
        }
        bool ok;
        int len = wr_utf8_check(p + i, n - i, &ok);
        if (!ok) {
            ++*bad;
            *bad_bytes += len;
        }
        i += len;
        cps++;
    }
    return cps;
}

/* ------------------------------------------------------------------------------------ strings */

#define WR_STR_HDR offsetof(wr_str, data)

WR_LIT(wr_empty_lit, 0, 0, "");
static wr_str *const wr_empty = (wr_str *)&wr_empty_lit_s;
WR_LIT(wr_true_lit, 4, 4, "true");
WR_LIT(wr_false_lit, 5, 5, "false");

/* The 128 ASCII characters as strings. */
#define WR_C1(c) {WR_IMMORTAL, 0, 1, 1, 1, {(char)(c), 0}}
#define WR_C4(c) WR_C1(c), WR_C1((c) + 1), WR_C1((c) + 2), WR_C1((c) + 3)
#define WR_C16(c) WR_C4(c), WR_C4((c) + 4), WR_C4((c) + 8), WR_C4((c) + 12)
#define WR_C64(c) WR_C16(c), WR_C16((c) + 16), WR_C16((c) + 32), WR_C16((c) + 48)
static struct { uint32_t rc, hash; wr_len len, cps, cap; char data[8]; } wr_ascii[128] = {WR_C64(0), WR_C64(64)};

WR_INLINE wr_str *wr_ascii_str(char c) { return (wr_str *)&wr_ascii[(unsigned char)c & 127]; }
/* Strings are immutable, so an unchanged result may be the argument itself. */
WR_INLINE wr_str *wr_str_same(const wr_str *s) { return wr_str_retain((wr_str *)(uintptr_t)s); }
WR_INLINE bool wr_str_ascii(const wr_str *s) { return s->len == s->cps; }

/* Remembers where a character of the last non-ASCII string was found, which makes loops over s[i]
 * linear. Cleared when that string is released. */
static struct { const wr_str *s; int64_t cp, off; } wr_pos;

/* A string with room for `cap` bytes; the caller fills data and sets nothing else but data. */
static wr_str *wr_str_reserve(int64_t len, int64_t cps, int64_t cap) {
    if (WR_UNLIKELY(cap > (int64_t)(PTRDIFF_MAX - 64))) wr_oom();
    size_t size = wr_good_size(WR_STR_HDR + (size_t)cap + 1);
    wr_str *s = (wr_str *)wr_alloc_any(size);
    s->rc = 1;
    s->hash = 0;
    s->len = (wr_len)len;
    s->cps = (wr_len)cps;
    s->cap = (wr_len)(size - WR_STR_HDR - 1);
    s->data[len] = 0;
    return s;
}

static void wr_str_free(wr_str *s) {
    if (WR_UNLIKELY(wr_pos.s == s)) wr_pos.s = NULL;
    wr_free_any(s, WR_STR_HDR + (size_t)s->cap + 1);
}

/* Copies valid UTF-8 whose number of code points is known. */
static wr_str *wr_str_make_n(const char *bytes, int64_t len, int64_t cps) {
    if (len <= 1) {
        if (len <= 0) return wr_empty;
        return wr_ascii_str(bytes[0]);
    }
    wr_str *s = wr_str_reserve(len, cps, len);
    wr_copy(s->data, bytes, (size_t)len);
    return s;
}

static wr_str *wr_str_new(const char *bytes, wr_len len) {
    return wr_str_make_n(bytes, len, wr_utf8_count(bytes, len));
}

static wr_str *wr_site_of(const void *error) {
    wr_loc loc = wr_raised.at;
    if (!loc || error != wr_raised.error) return wr_str_new("", 0);
    const char *file = wr_files[loc >> 20];
    wr_len n = (wr_len)strlen(file);
    wr_str *s = wr_str_reserve(n + 1 + WR_INT_BUF, 0, n + 1 + WR_INT_BUF);
    memcpy(s->data, file, (size_t)n);
    s->data[n++] = ':';
    n += wr_fmt_u64(s->data + n, loc & 0xFFFFF);
    s->data[n] = 0;
    s->len = n;
    s->cps = wr_utf8_count(s->data, n);
    return s;
}

/* Replaces invalid sequences; `bad`, `bad_bytes`, `cps` come from wr_utf8_scan. */
static wr_str *wr_str_repair(const char *p, int64_t n, int64_t cps, int64_t bad, int64_t bad_bytes) {
    wr_str *s = wr_str_reserve(n - bad_bytes + 3 * bad, cps, n - bad_bytes + 3 * bad);
    char *d = s->data;
    for (int64_t i = 0; i < n;) {
        bool ok;
        int len = wr_utf8_check(p + i, n - i, &ok);
        if (ok) {
            for (int k = 0; k < len; k++) *d++ = p[i + k];
        } else {
            *d++ = (char)0xEF;
            *d++ = (char)0xBF;
            *d++ = (char)0xBD;
        }
        i += len;
    }
    return s;
}

static wr_str *wr_str_from_bytes(const char *bytes, wr_len len) {
    int64_t bad, bad_bytes, cps = wr_utf8_scan(bytes, len, &bad, &bad_bytes);
    if (bad) return wr_str_repair(bytes, len, cps, bad, bad_bytes);
    return wr_str_make_n(bytes, len, cps);
}

static wr_str *wr_str_from_cstr(const char *s) {
    return s ? wr_str_from_bytes(s, (wr_len)strlen(s)) : wr_empty;
}

/* Turns a string that was filled with unchecked bytes from outside into a proper one. */
static wr_str *wr_str_adopt(wr_str *s) {
    int64_t bad, bad_bytes, cps = wr_utf8_scan(s->data, s->len, &bad, &bad_bytes);
    if (!bad) {
        s->cps = (wr_len)cps;
        return s;
    }
    wr_str *r = wr_str_repair(s->data, s->len, cps, bad, bad_bytes);
    wr_str_free(s);
    return r;
}

static wr_str *wr_str_concat2(const wr_str *a, const wr_str *b) {
    if (!a->len) return wr_str_same(b);
    if (!b->len) return wr_str_same(a);
    int64_t len = (int64_t)a->len + b->len;
    wr_str *s = wr_str_reserve(len, (int64_t)a->cps + b->cps, len);
    wr_copy(s->data, a->data, (size_t)a->len);
    wr_copy(s->data + a->len, b->data, (size_t)b->len);
    return s;
}

static wr_str *wr_str_concat_n(int n, const wr_str *const *parts) {
    int64_t len = 0, cps = 0;
    for (int i = 0; i < n; i++) {
        len += parts[i]->len;
        cps += parts[i]->cps;
        if (WR_UNLIKELY(len > (int64_t)(PTRDIFF_MAX - 64))) wr_oom();
    }
    if (!len) return wr_empty;
    wr_str *s = wr_str_reserve(len, cps, len);
    char *d = s->data;
    for (int i = 0; i < n; i++) {
        wr_copy(d, parts[i]->data, (size_t)parts[i]->len);
        d += parts[i]->len;
    }
    return s;
}

/* Gives `*place` room for `need` bytes and makes the caller its only owner. */
/* Takes t and returns the text with more room. It does not take the address of a variable: that would keep
 * the variable in memory, and every append would wait for it. */
static WR_NOINLINE wr_str *wr_str_grow(wr_str *t, int64_t need) {
    if (t->rc != 1) { /* shared or static: the first append makes a copy without much reserve */
        wr_str *n = wr_str_reserve(t->len, t->cps, need);
        memcpy(n->data, t->data, (size_t)t->len);
        wr_str_release(t);
        return n;
    }
    if (need > (int64_t)(PTRDIFF_MAX - 64)) wr_oom();
    int64_t cap = t->cap, want = cap + (cap < (1 << 20) ? cap : cap / 2);
    if (want < need) want = need;
    if (want > (int64_t)(PTRDIFF_MAX - 64)) want = need;
    size_t old_size = WR_STR_HDR + (size_t)cap + 1, size = wr_good_size(WR_STR_HDR + (size_t)want + 1);
    if (wr_pos.s == t) wr_pos.s = NULL; /* the address may change */
    t = (wr_str *)wr_realloc(t, old_size, size);
    t->cap = (wr_len)(size - WR_STR_HDR - 1);
    return t;
}

static wr_str *wr_str_appended(wr_str *t, const wr_str *s) { /* takes t */
    int64_t add = s->len, add_cps = s->cps, old = t->len;
    if (!add) return t;
    if (!old && t->rc != 1) {
        wr_str *n = wr_str_same(s);
        wr_str_release(t);
        return n;
    }
    bool self = s == t;
    if (t->rc != 1 || add > t->cap - old) {
        t = wr_str_grow(t, old + add);
        if (self) s = t;
    }
    if (self) {
        memcpy(t->data + old, t->data, (size_t)add);
    } else {
        wr_copy(t->data + old, s->data, (size_t)add);
    }
    t->len = (wr_len)(old + add);
    t->cps += (wr_len)add_cps;
    t->hash = 0;
    t->data[old + add] = 0;
    return t;
}

static bool wr_str_eq(const wr_str *a, const wr_str *b) {
    if (a == b) return true;
    if (a->len != b->len) return false;
    if (a->hash && b->hash && a->hash != b->hash) return false;
    return !memcmp(a->data, b->data, (size_t)a->len);
}

/* UTF-8 was designed so that the order of the bytes is the order of the code points. */
static int64_t wr_str_cmp(const wr_str *a, const wr_str *b) {
    int c = memcmp(a->data, b->data, (size_t)(a->len < b->len ? a->len : b->len));
    if (c) return c < 0 ? -1 : 1;
    return (a->len > b->len) - (a->len < b->len);
}

#define WR_MIX 0x9E3779B97F4A7C15ull
WR_INLINE uint64_t wr_rotl(uint64_t x, int n) { return x << n | x >> (64 - n); }
WR_INLINE uint64_t wr_mix64(uint64_t h) {
    h ^= h >> 32;
    h *= 0xD6E8FEB86659FD93ull;
    h ^= h >> 32;
    h *= 0xD6E8FEB86659FD93ull;
    return h ^ h >> 32;
}

static uint32_t wr_str_hash(const wr_str *s) {
    if (WR_LIKELY(s->hash)) return s->hash;
    const char *p = s->data;
    size_t n = (size_t)s->len;
    uint64_t h = (uint64_t)n * WR_MIX, w = 0;
    for (; n > 8; p += 8, n -= 8) h = (wr_rotl(h, 23) ^ wr_load64(p)) * WR_MIX;
    if (n >= 4) {
        w = wr_load32(p) | (uint64_t)wr_load32(p + n - 4) << 32;
    } else if (n) {
        w = (uint64_t)(unsigned char)p[0] | (uint64_t)(unsigned char)p[n >> 1] << 8 |
            (uint64_t)(unsigned char)p[n - 1] << 16;
    }
    uint32_t r = (uint32_t)wr_mix64((wr_rotl(h, 23) ^ w) * WR_MIX);
    if (!r) r = 1;
    ((wr_str *)(uintptr_t)s)->hash = r; /* a cache: strings are never in read-only memory */
    return r;
}

/* Offset of the character that comes n characters after the one at `off`. */
static int64_t wr_utf8_forward(const wr_str *s, int64_t off, int64_t n) {
    const char *p = s->data;
    int64_t len = s->len;
    while (off + 8 <= len) {
        unsigned c = wr_word_leads(wr_load64(p + off));
        if (c > n) break;
        n -= c;
        off += 8;
    }
    for (; off < len; off++) {
        if (wr_is_cont(p[off])) continue;
        if (!n--) return off;
    }
    return len;
}

/* Offset of the character that comes n characters before the one at `off`. */
static int64_t wr_utf8_backward(const wr_str *s, int64_t off, int64_t n) {
    const char *p = s->data;
    while (off >= 8) {
        unsigned c = wr_word_leads(wr_load64(p + off - 8));
        if (c >= n) break;
        n -= c;
        off -= 8;
    }
    while (n) n -= !wr_is_cont(p[--off]);
    return off;
}

/* Byte offset of code point `cp` (0 <= cp <= cps) of a non-ASCII string. */
static int64_t wr_str_seek(const wr_str *s, int64_t cp) {
    int64_t at = 0, off = 0, end = s->cps - cp, best = cp;
    if (wr_pos.s == s) {
        int64_t d = cp - wr_pos.cp;
        if ((d < 0 ? -d : d) < best) {
            at = wr_pos.cp;
            off = wr_pos.off;
            best = d < 0 ? -d : d;
        }
    }
    if (end < best) {
        at = s->cps;
        off = s->len;
    }
    off = cp >= at ? wr_utf8_forward(s, off, cp - at) : wr_utf8_backward(s, off, at - cp);
    wr_pos.s = s;
    wr_pos.cp = cp;
    wr_pos.off = off;
    return off;
}

WR_INLINE int64_t wr_str_offset(const wr_str *s, int64_t cp) { return wr_str_ascii(s) ? cp : wr_str_seek(s, cp); }

static wr_str *wr_str_char_at(const wr_str *s, int64_t off, unsigned char b) {
    return WR_LIKELY(b < 128) ? wr_ascii_str((char)b) : wr_str_off_char(s, off);
}

static int64_t wr_str_off_next(const wr_str *s, int64_t off) {
    if (off >= s->len) return s->len;
    return off + wr_utf8_len(s->data[off]);
}

static wr_str *wr_str_off_char(const wr_str *s, int64_t off) {
    if (WR_UNLIKELY(off < 0 || off >= s->len)) return wr_empty;
    const char *p = s->data + off;
    if (WR_LIKELY(!(*p & 0x80))) return wr_ascii_str(*p);
    return wr_str_make_n(p, wr_utf8_len(*p), 1);
}

static wr_str *wr_str_index(const wr_str *s, int64_t i, wr_loc loc) {
    int64_t n = s->cps, at = i < 0 ? i + n : i;
    if (WR_UNLIKELY((uint64_t)at >= (uint64_t)n)) wr_panic_index(i, n, loc);
    if (WR_LIKELY(wr_str_ascii(s))) return wr_ascii_str(s->data[at]);
    return wr_str_off_char(s, wr_str_seek(s, at));
}

static wr_str *wr_str_slice(const wr_str *s, int64_t lo, int64_t hi) {
    int64_t n = s->cps;
    if (lo < 0) lo = lo + n < 0 ? 0 : lo + n;
    if (hi < 0) hi += n;
    if (hi > n) hi = n;
    if (lo >= hi) return wr_empty;
    if (hi - lo == n) return wr_str_same(s);
    if (wr_str_ascii(s)) return wr_str_make_n(s->data + lo, hi - lo, hi - lo);
    int64_t a = wr_str_seek(s, lo), b = wr_str_seek(s, hi);
    return wr_str_make_n(s->data + a, b - a, hi - lo);
}

/* ------------------------------------------------------------------------------------- search */

#define WR_RK 0x9E3779B1u

/* Substring search whose running time is linear whatever the input is (Rabin-Karp). */
static const char *wr_find_linear(const char *h, size_t hn, const char *n, size_t nn) {
    uint32_t want = 0, have = 0, top = 1;
    for (size_t i = 0; i < nn; i++) {
        want = want * WR_RK + (unsigned char)n[i];
        have = have * WR_RK + (unsigned char)h[i];
        if (i) top *= WR_RK;
    }
    for (const char *end = h + (hn - nn);; h++) {
        if (have == want && !memcmp(h, n, nn)) return h;
        if (h == end) return NULL;
        have = (have - (unsigned char)h[0] * top) * WR_RK + (unsigned char)h[nn];
    }
}

/* First occurrence, or NULL. Looks for the first byte with the fast memchr of the platform and gives
 * up on that when it stops too often without success. */
static const char *wr_find(const char *h, size_t hn, const char *n, size_t nn) {
    if (!nn) return h;
    if (nn > hn) return NULL;
    if (nn == 1) return wr_memchr(h, n[0], hn);
    const char *p = h, *end = h + (hn - nn) + 1;
    size_t stops = 0;
    char second = n[1], last = n[nn - 1];
    while (p < end && (p = wr_memchr(p, n[0], (size_t)(end - p)))) {
        if (p[1] == second && p[nn - 1] == last && !memcmp(p, n, nn)) return p;
        p++;
        if (++stops > 16 + ((size_t)(p - h) >> 4) && p < end) return wr_find_linear(p, hn - (size_t)(p - h), n, nn);
    }
    return NULL;
}

static const char *wr_rfind(const char *h, size_t hn, const char *n, size_t nn) {
    if (nn > hn) return NULL;
    if (!nn) return h + hn;
    const char *p = h + (hn - nn);
    if (nn == 1) {
        for (;; p--) {
            if (*p == n[0]) return p;
            if (p == h) return NULL;
        }
    }
    uint32_t want = 0, have = 0, top = 1;
    for (size_t i = nn; i--;) {
        want = want * WR_RK + (unsigned char)n[i];
        have = have * WR_RK + (unsigned char)p[i];
        if (i) top *= WR_RK;
    }
    for (;; p--) {
        if (have == want && !memcmp(p, n, nn)) return p;
        if (p == h) return NULL;
        have = (have - (unsigned char)p[nn - 1] * top) * WR_RK + (unsigned char)p[-1];
    }
}

static int64_t wr_str_find(const wr_str *s, const wr_str *needle, int64_t start) {
    int64_t n = s->cps;
    if (start < 0) start = start + n < 0 ? 0 : start + n;
    if (start > n) return -1;
    int64_t off = start ? wr_str_offset(s, start) : 0;
    const char *base = s->data + off;
    const char *p = wr_find(base, (size_t)(s->len - off), needle->data, (size_t)needle->len);
    if (!p) return -1;
    if (wr_str_ascii(s)) return p - s->data;
    int64_t at = start + wr_utf8_count(base, p - base);
    /* The caller probably goes on from here. */
    wr_pos.s = s;
    wr_pos.cp = at;
    wr_pos.off = p - s->data;
    return at;
}

static int64_t wr_str_rfind(const wr_str *s, const wr_str *needle) {
    const char *p = wr_rfind(s->data, (size_t)s->len, needle->data, (size_t)needle->len);
    if (!p) return -1;
    return wr_str_ascii(s) ? p - s->data : wr_utf8_count(s->data, p - s->data);
}

static wr_str *wr_str_replace(const wr_str *s, const wr_str *from, const wr_str *to) {
    size_t fn = (size_t)from->len, tn = (size_t)to->len;
    const char *p = s->data, *end = s->data + s->len;
    const char *q = fn ? wr_find(p, (size_t)s->len, from->data, fn) : NULL;
    if (!q) return wr_str_same(s);
    int64_t count = 0;
    for (const char *r = q; r; r = wr_find(r + fn, (size_t)(end - r) - fn, from->data, fn)) count++;
    if ((int64_t)tn > (int64_t)fn &&
        (int64_t)(tn - fn) > ((int64_t)(PTRDIFF_MAX - 64) - s->len) / count)
        wr_oom();
    int64_t len = s->len + count * ((int64_t)tn - (int64_t)fn);
    if (!len) return wr_empty;
    wr_str *t = wr_str_reserve(len, s->cps + count * ((int64_t)to->cps - from->cps), len);
    char *d = t->data;
    while (q) {
        wr_copy(d, p, (size_t)(q - p));
        d += q - p;
        wr_copy(d, to->data, tn);
        d += tn;
        p = q + fn;
        q = wr_find(p, (size_t)(end - p), from->data, fn);
    }
    wr_copy(d, p, (size_t)(end - p));
    return t;
}

/* ----------------------------------------------------------------------------- case, trimming */

static wr_str *wr_str_map_case(const wr_str *s, char first) {
    int64_t i = 0, n = s->len;
    while (i < n && (unsigned char)(s->data[i] - first) >= 26) i++;
    if (i == n) return wr_str_same(s);
    wr_str *t = wr_str_reserve(n, s->cps, n);
    const char *restrict from = s->data;
    char *restrict to = t->data;
    for (i = 0; i < n; i++) to[i] = (char)(from[i] ^ ((unsigned char)(from[i] - first) < 26 ? 0x20 : 0));
    return t;
}
static wr_str *wr_str_upper(const wr_str *s) { return wr_str_map_case(s, 'a'); }
static wr_str *wr_str_lower(const wr_str *s) { return wr_str_map_case(s, 'A'); }

/* Is the character of `len` bytes at p one of `chars`? */
static bool wr_char_in(const char *p, int len, const wr_str *chars) {
    if (len == 1) return wr_memchr(chars->data, *p, (size_t)chars->len) != NULL;
    return wr_find(chars->data, (size_t)chars->len, p, (size_t)len) != NULL;
}

static wr_str *wr_str_strip(const wr_str *s, const wr_str *chars, int64_t mode) {
    int64_t lo = 0, hi = s->len, cut = 0;
    if (mode & 1) {
        while (lo < hi) {
            int len = wr_utf8_len(s->data[lo]);
            if (!wr_char_in(s->data + lo, len, chars)) break;
            lo += len;
            cut++;
        }
    }
    if (mode & 2) {
        while (lo < hi) {
            int64_t at = hi - 1;
            while (wr_is_cont(s->data[at])) at--;
            if (!wr_char_in(s->data + at, (int)(hi - at), chars)) break;
            hi = at;
            cut++;
        }
    }
    if (!cut) return wr_str_same(s);
    return wr_str_make_n(s->data + lo, hi - lo, s->cps - cut);
}

static bool wr_str_starts_with(const wr_str *s, const wr_str *p) {
    return p->len <= s->len && !memcmp(s->data, p->data, (size_t)p->len);
}
static bool wr_str_ends_with(const wr_str *s, const wr_str *p) {
    return p->len <= s->len && !memcmp(s->data + (s->len - p->len), p->data, (size_t)p->len);
}

static wr_str *wr_str_repeat(const wr_str *s, int64_t n) {
    if (n <= 0 || !s->len) return wr_empty;
    if (n == 1) return wr_str_same(s);
    if (n > (int64_t)(PTRDIFF_MAX - 64) / s->len) wr_oom();
    int64_t len = s->len * n;
    wr_str *t = wr_str_reserve(len, s->cps * n, len);
    if (s->len == 1) {
        memset(t->data, s->data[0], (size_t)len);
        return t;
    }
    memcpy(t->data, s->data, (size_t)s->len);
    for (int64_t done = s->len; done < len;) {
        int64_t part = done < len - done ? done : len - done;
        memcpy(t->data + done, t->data, (size_t)part);
        done += part;
    }
    return t;
}

static int64_t wr_str_ord(const wr_str *s, wr_loc loc) {
    if (WR_UNLIKELY(s->cps != 1)) wr_panic("ord() expects one character", loc);
    return wr_utf8_decode(s->data);
}

static wr_str *wr_str_chr(int64_t cp, wr_loc loc) {
    if (WR_LIKELY((uint64_t)cp < 128)) return wr_ascii_str((char)cp);
    if (WR_UNLIKELY(cp < 0 || cp > 0x10FFFF || (cp >= 0xD800 && cp <= 0xDFFF))) {
        char msg[WR_INT_BUF + 32];
        char *p = wr_put(msg, "invalid code point: ");
        p[wr_fmt_i64(p, cp)] = 0;
        wr_panic(msg, loc);
    }
    char buf[4];
    int n = wr_utf8_encode(buf, (uint32_t)cp);
    return wr_str_make_n(buf, n, 1);
}

/* ------------------------------------------------------------------------------ split and join */

/* Part of s that starts at byte `a` and ends before byte `b`. */
static wr_str *wr_str_part(const wr_str *s, int64_t a, int64_t b) {
    if (b - a == s->len) return wr_str_same(s);
    return wr_str_make_n(s->data + a, b - a, wr_str_ascii(s) ? b - a : wr_utf8_count(s->data + a, b - a));
}

static wr_str *wr_str_split_next(const wr_str *s, const wr_str *sep, int64_t *off) {
    int64_t at = *off;
    if (at < 0) return NULL;
    if (!sep->len) wr_panic("empty separator", 0);
    const char *p = wr_find(s->data + at, (size_t)(s->len - at), sep->data, (size_t)sep->len);
    if (!p) {
        *off = -1;
        return wr_str_part(s, at, s->len);
    }
    *off = p - s->data + sep->len;
    return wr_str_part(s, at, p - s->data);
}

WR_INLINE bool wr_is_space(char c) { return c == ' ' || (unsigned char)(c - '\t') < 5; }

/* Bytes of the white space character at p, 0 if there is another one. */
static int wr_wide_space_len(const char *p) {
    const unsigned char *u = (const unsigned char *)p;
    switch (u[0]) {
    case 0xC2: return u[1] == 0x85 || u[1] == 0xA0 ? 2 : 0;
    case 0xE1: return u[1] == 0x9A && u[2] == 0x80 ? 3 : 0;
    case 0xE2:
        if (u[1] == 0x80) return u[2] <= 0x8A || u[2] == 0xA8 || u[2] == 0xA9 || u[2] == 0xAF ? 3 : 0;
        return u[1] == 0x81 && u[2] == 0x9F ? 3 : 0;
    case 0xE3: return u[1] == 0x80 && u[2] == 0x80 ? 3 : 0;
    }
    return 0;
}
WR_INLINE int wr_space_len(const char *p) {
    unsigned char c = (unsigned char)*p;
    if (c <= ' ') return c == ' ' || (unsigned char)(c - 9) < 5 || (unsigned char)(c - 28) < 4;
    return c < 0xC2 ? 0 : wr_wide_space_len(p);
}

static wr_str *wr_str_split_ws_next(const wr_str *s, int64_t *off) {
    int64_t at = *off, n = s->len;
    if (at < 0) return NULL;
    int size;
    while (at < n && (size = wr_space_len(s->data + at))) at += size;
    if (at == n) {
        *off = -1;
        return NULL;
    }
    int64_t end = at + 1;
    size = 0;
    while (end < n && !(size = wr_space_len(s->data + end))) end++;
    *off = end == n ? -1 : end + size;
    return wr_str_part(s, at, end);
}

static wr_str *wr_names_next(const wr_str *joined, int64_t *off) {
    if (!joined->len) return NULL;
    return wr_str_split_next(joined, wr_ascii_str(0), off);
}

static wr_str *wr_str_join(const wr_str *sep, wr_str *const *items, wr_len n) {
    if (n <= 0) return wr_empty;
    if (n == 1) return wr_str_retain(items[0]);
    int64_t len = 0, cps = 0;
    for (wr_len i = 0; i < n; i++) {
        len += items[i]->len + (int64_t)sep->len;
        cps += items[i]->cps + (int64_t)sep->cps;
        if (WR_UNLIKELY(len > (int64_t)(PTRDIFF_MAX - 64))) wr_oom();
    }
    len -= sep->len;
    cps -= sep->cps;
    if (!len) return wr_empty;
    wr_str *s = wr_str_reserve(len, cps, len);
    char *d = s->data;
    for (wr_len i = 0; i < n; i++) {
        if (i && sep->len) {
            wr_copy(d, sep->data, (size_t)sep->len);
            d += sep->len;
        }
        wr_copy(d, items[i]->data, (size_t)items[i]->len);
        d += items[i]->len;
    }
    return s;
}

/* ----------------------------------------------------------------------------------- integers */

static const char wr_digit_pairs[201] =
    "0001020304050607080910111213141516171819202122232425262728293031323334353637383940414243444546474849"
    "5051525354555657585960616263646566676869707172737475767778798081828384858687888990919293949596979899";

static int wr_fmt_u64(char *buf, uint64_t v) {
    char tmp[20];
    int at = 20;
    while (v >= 100) {
        unsigned r = (unsigned)(v % 100) * 2;
        v /= 100;
        tmp[--at] = wr_digit_pairs[r + 1];
        tmp[--at] = wr_digit_pairs[r];
    }
    if (v >= 10) {
        tmp[--at] = wr_digit_pairs[v * 2 + 1];
        tmp[--at] = wr_digit_pairs[v * 2];
    } else {
        tmp[--at] = (char)('0' + v);
    }
    wr_copy(buf, tmp + at, (size_t)(20 - at));
    return 20 - at;
}

static int wr_fmt_i64(char *buf, int64_t v) {
    if (v >= 0) return wr_fmt_u64(buf, (uint64_t)v);
    buf[0] = '-';
    return 1 + wr_fmt_u64(buf + 1, 0 - (uint64_t)v);
}

static wr_str *wr_i64_to_str(int64_t v) {
    if ((uint64_t)v < 10) return wr_ascii_str((char)('0' + v));
    char buf[WR_INT_BUF];
    int n = wr_fmt_i64(buf, v);
    return wr_str_make_n(buf, n, n);
}

static wr_str *wr_u64_to_str(uint64_t v) {
    char buf[WR_INT_BUF];
    int n = wr_fmt_u64(buf, v);
    return wr_str_make_n(buf, n, n);
}

static wr_str *wr_bool_to_str(bool v) { return (wr_str *)(v ? (void *)&wr_true_lit_s : (void *)&wr_false_lit_s); }

static void wr_trim_spaces(const wr_str *s, const char **p, const char **end) {
    const char *a = s->data, *b = s->data + s->len;
    while (a < b && wr_is_space(*a)) a++;
    while (a < b && wr_is_space(b[-1])) b--;
    *p = a;
    *end = b;
}

static bool wr_parse_int(const wr_str *s, int64_t *out) {
    const char *p, *end;
    wr_trim_spaces(s, &p, &end);
    bool neg = false;
    if (p < end && (*p == '-' || *p == '+')) neg = *p++ == '-';
    if (p == end) return false;
    uint64_t v = 0, limit = (uint64_t)INT64_MAX + neg;
    for (bool digit = false; p < end; p++) {
        unsigned d = (unsigned char)(*p - '0');
        if (d > 9) {
            /* one underscore between two digits */
            if (*p != '_' || !digit || p + 1 == end) return false;
            digit = false;
            continue;
        }
        digit = true;
        if (v > (limit - d) / 10) return false;
        v = v * 10 + d;
    }
    *out = neg ? (int64_t)(0 - v) : (int64_t)v;
    return true;
}

static int64_t wr_hash_i64(int64_t v) {
    return (int64_t)(wr_mix64((uint64_t)v + WR_MIX) >> 11);
}

/* ------------------------------------------------------------------------------ powers of ten */

#if defined(__SIZEOF_INT128__) && !defined(WR_WASM)
__extension__ typedef unsigned __int128 wr_u128;
#endif

/* Low half of a * b; the high half goes to *hi. */
WR_INLINE uint64_t wr_mul128(uint64_t a, uint64_t b, uint64_t *hi) {
#if defined(__SIZEOF_INT128__) && !defined(WR_WASM)
    wr_u128 p = (wr_u128)a * b;
    *hi = (uint64_t)(p >> 64);
    return (uint64_t)p;
#else /* on wasm the compiler would call a function of compiler-rt */
    uint64_t a0 = (uint32_t)a, a1 = a >> 32, b0 = (uint32_t)b, b1 = b >> 32;
    uint64_t p00 = a0 * b0, p01 = a0 * b1, p10 = a1 * b0, p11 = a1 * b1;
    uint64_t mid = (p00 >> 32) + (uint32_t)p01 + (uint32_t)p10;
    *hi = p11 + (p01 >> 32) + (p10 >> 32) + (mid >> 32);
    return mid << 32 | (uint32_t)p00;
#endif
}

#if defined(WR_WASM)
/* The compiler calls this for overflow checks of 64-bit multiplications; normally it is in compiler-rt.
 * Weak, in case the program is linked with that library. */
__extension__ typedef __int128 wr_i128;
__attribute__((weak)) wr_i128 __multi3(wr_i128 a, wr_i128 b);
__attribute__((weak)) wr_i128 __multi3(wr_i128 a, wr_i128 b) {
    __extension__ typedef unsigned __int128 u128;
    uint64_t a0 = (uint64_t)a, a1 = (uint64_t)((u128)a >> 64), b0 = (uint64_t)b, b1 = (uint64_t)((u128)b >> 64), hi;
    uint64_t lo = wr_mul128(a0, b0, &hi);
    hi += a0 * b1 + a1 * b0;
    return (wr_i128)((u128)hi << 64 | lo);
}
#endif

#define WR_P10_MIN (-342)
#define WR_P10_MAX 324

/* Generated by runtime/c/tests/gen_pow10.py: k from -342 to 324, bases from -351, bias -1. */
static const uint64_t wr_p10_base[26][2] = { /* high, low */
    {0x8049A4AC0C5811AE, 0x205B896D777D6279},
    {0xCF42894A5DCE35EA, 0x52064CAC828675BA},
    {0xA76C582338ED2621, 0xAF2AF2B80AF6F24F},
    {0x873E4F75E2224E68, 0x5A7744A6E804A292},
    {0xDA7F5BF590966848, 0xAF39A475506A899F},
    {0xB080392CC4349DEC, 0xBD8D794D96AACFB4},
    {0x8E938662882AF53E, 0x547EB47B7282EE9D},
    {0xE65829B3046B0AFA, 0x0CB4A5A3112A5113},
    {0xBA121A4650E4DDEB, 0x92F34D62616CE414},
    {0x964E858C91BA2655, 0x3A6A07F8D510F870},
    {0xF2D56790AB41C2A2, 0xFAE27299423FB9C4},
    {0xC428D05AA4751E4C, 0xAA97E14C3C26B887},
    {0x9E74D1B791E07E48, 0x775EA264CF55347E},
    {0x8000000000000000, 0x0000000000000000},
    {0xCECB8F27F4200F3A, 0x0000000000000000},
    {0xA70C3C40A64E6C51, 0x999090B65F67D924},
    {0x86F0AC99B4E8DAFD, 0x69A028BB3DED71A4},
    {0xDA01EE641A708DE9, 0xE80E6F4820CC9496},
    {0xB01AE745B101E9E4, 0x5EC05DCFF72E7F90},
    {0x8E41ADE9FBEBC27D, 0x14588F13BE847308},
    {0xE5D3EF282A242E81, 0x8F1668C8A86DA5FB},
    {0xB9A74A0637CE2EE1, 0x6D953E2BD7173693},
    {0x95F83D0A1FB69CD9, 0x4ABDAF101564F98F},
    {0xF24A01A73CF2DCCF, 0xBC633B39673C8CED},
    {0xC3B8358109E84F07, 0x0A862F80EC4700C9},
    {0x9E19DB92B4E31BA9, 0x6C07A2C26A8346D2},
};
static const uint32_t wr_p10_fix[42] = { /* 2 bits per k */
    0x6A6AA995, 0x6A565555, 0x969A5656, 0x55555555, 0x95996956, 0x95AA6AAA,
    0xAAA9966A, 0x566AAA5A, 0xAAAAAAAA, 0x5556AAAA, 0x46195556, 0xA6AAA955,
    0x655A556A, 0x59569554, 0xA9555515, 0xA695AAAA, 0xA99965AA, 0x5AAAA555,
    0xAA5A6AA9, 0x9A6AA996, 0xA65A96AA, 0x55555595, 0x55555555, 0x55555555,
    0xA5555555, 0xAAAAAAAA, 0xAAA96AAA, 0xAAAA6AA9, 0x6A9AAA9A, 0x96A9AAAA,
    0x65A96A66, 0x5151AAA6, 0x54510655, 0xAAAAAA55, 0x9AA9AAAA, 0x9A695A5A,
    0x5116A955, 0x41955551, 0x66965551, 0x6565966A, 0x55515555, 0x0015A555,
};

static const uint64_t wr_pow5[27] = {
    1ull, 5ull, 25ull, 125ull, 625ull, 3125ull, 15625ull, 78125ull, 390625ull, 1953125ull, 9765625ull,
    48828125ull, 244140625ull, 1220703125ull, 6103515625ull, 30517578125ull, 152587890625ull,
    762939453125ull, 3814697265625ull, 19073486328125ull, 95367431640625ull, 476837158203125ull,
    2384185791015625ull, 11920928955078125ull, 59604644775390625ull, 298023223876953125ull,
    1490116119384765625ull,
};

/* 10^n for n <= 19 */
WR_INLINE uint64_t wr_pow10_u64(int n) { return wr_pow5[n] << n; }
/* floor(log2(10^k)) */
WR_INLINE int wr_log2_pow10(int k) { return (int)((k * (int64_t)1741647) >> 19); }

/* The smallest 128-bit number >= 10^k * 2^(127 - floor(log2(10^k))); exact for 0 <= k <= 55. */
static void wr_pow10_u128(int k, uint64_t *hi, uint64_t *lo) {
    unsigned n = (unsigned)(k - WR_P10_MIN), at = n + 9; /* the table starts at 10^-351 */
    const uint64_t *base = wr_p10_base[at / 27];
    uint64_t m = wr_pow5[at % 27], h, l;
    if (m == 1) {
        h = base[0];
        l = base[1];
    } else {
        uint64_t carry, top;
        uint64_t low = wr_mul128(base[1], m, &carry);
        uint64_t mid = wr_mul128(base[0], m, &top);
        mid += carry;
        top += mid < carry;
        int z = __builtin_clzll(top); /* >= 1, because m has at most 61 bits */
        h = top << z | mid >> (64 - z);
        l = mid << z | low >> (64 - z);
    }
    uint64_t fix = wr_p10_fix[n >> 4] >> (2 * (n & 15)) & 3; /* biased by 1 */
    uint64_t sum = l + fix;
    h += sum < l;
    h -= sum == 0;
    *hi = h;
    *lo = sum - 1;
}

/* --------------------------------------------------------------------------- float formatting */

/* Schubfach (R. Giulietti, "The Schubfach way to render doubles"): the shortest decimal number that
 * rounds to the float, and of those the closest one. */

/* The top 64 bits of g * cp / 2^64, with the last bit set when anything was cut off. */
WR_INLINE uint64_t wr_round_odd64(uint64_t gh, uint64_t gl, uint64_t cp) {
    uint64_t x1, y1;
    (void)wr_mul128(gl, cp, &x1);
    uint64_t y0 = wr_mul128(gh, cp, &y1);
    y0 += x1;
    y1 += y0 < x1;
    return y1 | (y0 > 1);
}

/* The same with a 64-bit factor and a result of 32 bits; cp < 2^32. */
WR_INLINE uint64_t wr_round_odd32(uint64_t g, uint64_t cp) {
    uint64_t y = (g >> 32) * cp + (((uint64_t)(uint32_t)g * cp) >> 32);
    return y >> 32 | ((uint32_t)y > 1);
}

/* value = c * 2^q, c > 0. `closer`: the next smaller float is only half as far away as the next bigger
 * one. Result: *digits * 10^(return value). `is32` selects the 32-bit variant of the products. */
WR_INLINE int wr_shortest(uint64_t c, int q, bool closer, bool is32, uint64_t *digits) {
    unsigned outside = c & 1; /* the ends of the interval round to an even significand */
    int k = (int)((q * (int64_t)1262611 - (closer ? 524031 : 0)) >> 22);
    int h = q + wr_log2_pow10(-k) + 1;
    uint64_t gh, gl;
    wr_pow10_u128(-k, &gh, &gl);
    uint64_t cbl = (4 * c - 2 + closer) << h, cb = (4 * c) << h, cbr = (4 * c + 2) << h;
    uint64_t vbl, vb, vbr;
    if (is32) {
        gh += gl != 0;
        vbl = wr_round_odd32(gh, cbl);
        vb = wr_round_odd32(gh, cb);
        vbr = wr_round_odd32(gh, cbr);
    } else {
        vbl = wr_round_odd64(gh, gl, cbl);
        vb = wr_round_odd64(gh, gl, cb);
        vbr = wr_round_odd64(gh, gl, cbr);
    }
    uint64_t lower = vbl + outside, upper = vbr - outside, s = vb / 4;
    if (s >= 10) {
        uint64_t sp = s / 10;
        bool up = lower <= 40 * sp, wp = 40 * sp + 40 <= upper;
        if (up != wp) {
            *digits = sp + wp;
            return k + 1;
        }
    }
    bool u = lower <= 4 * s, w = 4 * s + 4 <= upper;
    if (u != w) {
        *digits = s + w;
        return k;
    }
    uint64_t mid = 4 * s + 2;
    *digits = s + (vb > mid || (vb == mid && (s & 1)));
    return k;
}

/* Writes digits * 10^exp the way Python's repr does. */
static int wr_fmt_decimal(char *buf, uint64_t digits, int exp) {
    char d[20], *p = buf;
    int n = wr_fmt_u64(d, digits), point = n + exp; /* the decimal point comes after `point` digits */
    while (n > 1 && d[n - 1] == '0') n--;
    if (point > -4 && point <= 16) {
        if (point <= 0) {
            *p++ = '0';
            *p++ = '.';
            for (int i = point; i < 0; i++) *p++ = '0';
            memcpy(p, d, (size_t)n);
            return (int)(p - buf) + n;
        }
        if (n <= point) {
            memcpy(p, d, (size_t)n);
            p += n;
            for (int i = n; i < point; i++) *p++ = '0';
            *p++ = '.';
            *p++ = '0';
            return (int)(p - buf);
        }
        memcpy(p, d, (size_t)point);
        p[point] = '.';
        memcpy(p + point + 1, d + point, (size_t)(n - point));
        return n + 1;
    }
    *p++ = d[0];
    if (n > 1) {
        *p++ = '.';
        memcpy(p, d + 1, (size_t)(n - 1));
        p += n - 1;
    }
    int e = point - 1;
    *p++ = 'e';
    *p++ = e < 0 ? '-' : '+';
    if (e < 0) e = -e;
    if (e < 10) *p++ = '0';
    return (int)(p - buf) + wr_fmt_u64(p, (uint64_t)e);
}

WR_INLINE uint64_t wr_f64_bits(double v) { uint64_t b; memcpy(&b, &v, 8); return b; }
WR_INLINE double wr_f64_from_bits(uint64_t b) { double v; memcpy(&v, &b, 8); return v; }

/* "inf", "-inf", "nan" and the sign; returns the new write position or NULL when the text is complete. */
static char *wr_fmt_special(char *buf, double v, int *len) {
    if (v != v) {
        memcpy(buf, "nan", 3);
        *len = 3;
        return NULL;
    }
    char *p = buf;
    if (wr_f64_bits(v) >> 63) *p++ = '-';
    if (__builtin_fabs(v) > 1.7976931348623157e308) {
        memcpy(p, "inf", 3);
        *len = (int)(p - buf) + 3;
        return NULL;
    }
    return p;
}

static int wr_fmt_f64(char *buf, double v) {
    int len;
    char *p = wr_fmt_special(buf, v, &len);
    if (!p) return len;
    double a = __builtin_fabs(v);
    if (a < 9007199254740992.0 && a == (double)(int64_t)a) { /* small integers need no search */
        p += wr_fmt_u64(p, (uint64_t)(int64_t)a);
        *p++ = '.';
        *p++ = '0';
        return (int)(p - buf);
    }
    uint64_t bits = wr_f64_bits(a), frac = bits & 0xFFFFFFFFFFFFFull, digits;
    int e = (int)(bits >> 52), exp;
    if (e) {
        exp = wr_shortest(frac | 1ull << 52, e - 1075, !frac && e > 1, false, &digits);
    } else {
        exp = wr_shortest(frac, -1074, false, false, &digits);
    }
    return (int)(p - buf) + wr_fmt_decimal(p, digits, exp);
}

static int wr_fmt_f32(char *buf, float v) {
    int len;
    char *p = wr_fmt_special(buf, (double)v, &len);
    if (!p) return len;
    float a = __builtin_fabsf(v);
    if (a < 16777216.0f && a == (float)(int32_t)a) {
        p += wr_fmt_u64(p, (uint64_t)(int32_t)a);
        *p++ = '.';
        *p++ = '0';
        return (int)(p - buf);
    }
    uint32_t bits;
    memcpy(&bits, &a, 4);
    uint64_t frac = bits & 0x7FFFFF, digits;
    int e = (int)(bits >> 23), exp;
    if (e) {
        exp = wr_shortest(frac | 1u << 23, e - 150, !frac && e > 1, true, &digits);
    } else {
        exp = wr_shortest(frac, -149, false, true, &digits);
    }
    return (int)(p - buf) + wr_fmt_decimal(p, digits, exp);
}

static wr_str *wr_f64_to_str(double v) {
    char buf[WR_FLOAT_BUF];
    int n = wr_fmt_f64(buf, v);
    return wr_str_make_n(buf, n, n);
}

static wr_str *wr_f32_to_str(float v) {
    char buf[WR_FLOAT_BUF];
    int n = wr_fmt_f32(buf, v);
    return wr_str_make_n(buf, n, n);
}

/* Adds one to the decimal number d[0..n), which may contain a '.'. Returns the carry. */
static bool wr_decimal_inc(char *d, int64_t n) {
    while (n--) {
        if (d[n] == '.') continue;
        if (d[n] != '9') {
            d[n]++;
            return false;
        }
        d[n] = '0';
    }
    return true;
}

/* Multiplies a little-endian number by m and adds `carry`; returns what does not fit. */
static uint32_t wr_big_mul(uint32_t *x, int n, uint32_t m, uint32_t carry) {
    for (int i = 0; i < n; i++) {
        uint64_t t = (uint64_t)x[i] * m + carry;
        x[i] = (uint32_t)t;
        carry = (uint32_t)(t >> 32);
    }
    return carry;
}

static char *wr_put_padded(char *p, uint64_t v, int width) {
    char tmp[20];
    int n = wr_fmt_u64(tmp, v);
    for (int i = n; i < width; i++) *p++ = '0';
    memcpy(p, tmp, (size_t)n);
    return p + n;
}

static wr_str *wr_f64_to_fixed(double v, int64_t digits) {
    char head[8];
    int len;
    char *sign_end = wr_fmt_special(head, v, &len);
    if (!sign_end) return wr_str_make_n(head, len, len);
    int64_t neg = sign_end - head;
    if (digits < 0) digits = 0;
    if (digits > (1 << 30)) wr_oom();
    uint64_t bits = wr_f64_bits(v) & ~(1ull << 63), m = bits & 0xFFFFFFFFFFFFFull;
    int e = (int)(bits >> 52);
    if (e) {
        m |= 1ull << 52;
        e -= 1075;
    } else {
        e = -1074;
    }

    /* Usual case: v * 10^digits fits into 128 bits and its integral part into 64. */
    if (digits <= 19 && e <= 0) {
        uint64_t hi, lo = wr_mul128(m, wr_pow10_u64((int)digits), &hi), q = 0, rest_hi = 0, rest_lo = 0;
        int s = -e;
        bool fits = true, up;
        if (s == 0) {
            q = lo;
            fits = hi == 0;
        } else if (s < 64) {
            fits = hi >> s == 0;
            q = hi << (64 - s) | lo >> s;
            rest_hi = lo << (64 - s);
        } else if (s < 128) {
            q = s == 64 ? hi : hi >> (s - 64);
            rest_hi = s == 64 ? lo : hi << (128 - s) | lo >> (s - 64);
            rest_lo = s == 64 ? 0 : lo << (128 - s);
        } else {
            rest_lo = 1; /* the product is below 2^117, so less than half */
        }
        if (fits) {
            up = rest_hi > 1ull << 63 || (rest_hi == 1ull << 63 && (rest_lo || (q & 1)));
            q += up; /* at most 2^63.x: an overflow would need all 64 bits set */
            if (WR_LIKELY(q || !up)) {
                char buf[48], *p = buf;
                uint64_t unit = wr_pow10_u64((int)digits);
                if (neg) *p++ = '-';
                p += wr_fmt_u64(p, q / unit);
                if (digits) {
                    *p++ = '.';
                    p = wr_put_padded(p, q % unit, (int)digits);
                }
                return wr_str_make_n(buf, p - buf, p - buf);
            }
        }
    }

    /* Integral part: at most 1024 bits, 309 digits. */
    char whole[320];
    int nwhole = 0;
    uint32_t x[36];
    int n = 0;
    if (e < 0) {
        nwhole = wr_fmt_u64(whole, -e < 64 ? m >> -e : 0);
    } else {
        for (int i = 0; i < 36; i++) x[i] = 0;
        int w = e >> 5, b = e & 31;
        x[w] = (uint32_t)(m << b);
        x[w + 1] = (uint32_t)(m << b >> 32);
        x[w + 2] = b ? (uint32_t)(m >> (64 - b)) : 0;
        n = w + 3;
        uint32_t parts[40];
        int np = 0;
        while (n) {
            uint64_t r = 0;
            for (int i = n; i--;) {
                r = r << 32 | x[i];
                x[i] = (uint32_t)(r / 1000000000);
                r %= 1000000000;
            }
            parts[np++] = (uint32_t)r;
            while (n && !x[n - 1]) n--;
        }
        char *p = whole + wr_fmt_u64(whole, parts[np - 1]);
        while (--np) p = wr_put_padded(p, parts[np - 1], 9);
        nwhole = (int)(p - whole);
    }
    int64_t total = neg + nwhole + (digits ? 1 + digits : 0);
    /* One more byte in front for a carry out of the integral part. */
    wr_str *s = wr_str_reserve(total + 1, total + 1, total + 1);
    char *start = s->data + 1 + neg, *p = start;
    memcpy(p, whole, (size_t)nwhole);
    p += nwhole;
    bool up = false;
    if (digits) *p++ = '.';
    int64_t left = digits;
    if (e < 0) {
        /* Fraction with -e bits as a number of n words: every multiplication by 10^9 moves nine digits
         * into the word above it. */
        n = (-e + 31) >> 5;
        int shift = n * 32 + e;
        uint64_t f = -e < 64 ? m & ((1ull << -e) - 1) : m;
        for (int i = 0; i < n; i++) x[i] = 0;
        x[0] = (uint32_t)(f << shift);
        if (n > 1) x[1] = (uint32_t)(f << shift >> 32);
        if (n > 2) x[2] = shift ? (uint32_t)(f >> (64 - shift)) : 0;
        int low = 0; /* words below are 0 */
        while (left && low < n) {
            int step = left < 9 ? (int)left : 9;
            uint32_t top = wr_big_mul(x + low, n - low, (uint32_t)wr_pow10_u64(step), 0);
            p = wr_put_padded(p, top, step);
            left -= step;
            while (low < n && !x[low]) low++;
        }
        if (low < n) {
            up = x[n - 1] > 0x80000000u;
            if (x[n - 1] == 0x80000000u) {
                char last = digits ? p[-1] : whole[nwhole - 1];
                up = low < n - 1 || (last & 1);
            }
        }
    }
    memset(p, '0', (size_t)left);
    p += left;
    if (up && wr_decimal_inc(start, p - start)) *--start = '1';
    if (neg) *--start = '-';
    int64_t used = p - start;
    if (start != s->data) memmove(s->data, start, (size_t)used);
    s->data[used] = 0;
    s->len = s->cps = (wr_len)used;
    return s;
}

/* ------------------------------------------------------------------------------ float parsing */

/* Rounds (hi:lo) * 2^e to the nearest double, ties to even. The top bit of hi or the one below it is set;
 * `sticky` stands for more bits after lo. */
static double wr_round_u128(uint64_t hi, uint64_t lo, bool sticky, int e) {
    if (!(hi >> 63)) {
        hi = hi << 1 | lo >> 63;
        lo <<= 1;
        e--;
    }
    e += 127; /* the value is 1.xxx * 2^e */
    if (e > 1023) return __builtin_inf();
    int cut = 11; /* bits of hi after the significand */
    if (e < -1022) cut += -1022 - e;
    if (cut > 64) return 0;
    uint64_t m = cut == 64 ? 0 : hi >> cut, rest = hi << (64 - cut);
    bool up = rest > 1ull << 63 || (rest == 1ull << 63 && (lo || sticky || (m & 1)));
    /* A carry out of the significand moves into the exponent, which is just what is needed. */
    uint64_t bits = e < -1022 ? m : ((uint64_t)(e + 1022) << 52) + m;
    return wr_f64_from_bits(bits + up);
}

/* Little-endian numbers of up to 4096 bits. The biggest ones needed have about 2700. */
typedef struct { int n; uint32_t w[128]; } wr_big;

static void wr_big_mul_small(wr_big *b, uint32_t m, uint32_t add) {
    uint32_t carry = wr_big_mul(b->w, b->n, m, add);
    if (carry) b->w[b->n++] = carry;
}
static void wr_big_mul_pow5(wr_big *b, int e) {
    for (; e >= 13; e -= 13) wr_big_mul_small(b, 1220703125u, 0);
    if (e) wr_big_mul_small(b, (uint32_t)wr_pow5[e], 0);
}
static void wr_big_shl(wr_big *b, int s) {
    int words = s >> 5, bits = s & 31;
    if (bits) wr_big_mul_small(b, 1u << bits, 0);
    if (words) {
        memmove(b->w + words, b->w, (size_t)b->n * 4);
        memset(b->w, 0, (size_t)words * 4);
        b->n += words;
    }
}
static int wr_big_cmp(const wr_big *a, const wr_big *b) {
    if (a->n != b->n) return a->n < b->n ? -1 : 1;
    for (int i = a->n; i--;)
        if (a->w[i] != b->w[i]) return a->w[i] < b->w[i] ? -1 : 1;
    return 0;
}

/* Decides between the finite double `low` and the next one by comparing the decimal number with the
 * point in the middle.
 * The number is the digits of p[0..end) (which may contain a '.') times 10^exp10; no middle has more
 * than 767 digits, so that later ones only matter as "a bit more". */
static WR_NOINLINE double wr_parse_exact(const char *p, const char *end, int64_t exp10, double low) {
    wr_big a, b;
    uint64_t bits = wr_f64_bits(low), m = bits & 0xFFFFFFFFFFFFFull;
    int e = (int)(bits >> 52), used = 0;
    bool more = false;
    if (e) m |= 1ull << 52;
    e = (e ? e : 1) - 1076;
    m = 2 * m + 1; /* the middle is m * 2^e */
    a.n = 0;
    for (; p < end; p++) {
        if (*p == '.' || (!used && *p == '0')) continue;
        if (used < 780) {
            wr_big_mul_small(&a, 10, (uint32_t)(*p - '0'));
            used++;
        } else {
            exp10++;
            if (*p != '0') more = true;
        }
    }
    b.w[0] = (uint32_t)m;
    b.w[1] = (uint32_t)(m >> 32);
    b.n = b.w[1] ? 2 : 1;
    int exp = (int)exp10; /* the caller made sure that the number is in the range of doubles */
    if (exp >= 0) {
        wr_big_mul_pow5(&a, exp);
    } else {
        wr_big_mul_pow5(&b, -exp);
    }
    if (exp > e) {
        wr_big_shl(&a, exp - e);
    } else {
        wr_big_shl(&b, e - exp);
    }
    int c = wr_big_cmp(&a, &b);
    if (!c && more) c = 1;
    return wr_f64_from_bits(bits + (c > 0 || (c == 0 && (bits & 1))));
}

static bool wr_ends_ignoring_case(const char *p, const char *end, const char *word) {
    for (; *word; word++, p++)
        if (p == end || (*p | 0x20) != *word) return false;
    return p == end;
}

static bool wr_parse_float_text(const char *p, const char *end, double *out) {
    bool neg = false;
    if (p < end && (*p == '-' || *p == '+')) neg = *p++ == '-';
    if (wr_ends_ignoring_case(p, end, "inf") || wr_ends_ignoring_case(p, end, "infinity")) {
        *out = neg ? -__builtin_inf() : __builtin_inf();
        return true;
    }
    if (wr_ends_ignoring_case(p, end, "nan")) {
        *out = __builtin_nan("");
        return true;
    }
    const char *first = p;
    uint64_t w = 0;
    int used = 0;           /* significant digits in w, at most 19 */
    int64_t exp = 0;        /* value = w * 10^exp, plus a bit when `cut` */
    int64_t frac = 0;       /* digits after the point */
    bool any = false, dot = false, cut = false;
    for (; p < end; p++) {
        unsigned d = (unsigned char)(*p - '0');
        if (d > 9) {
            if (*p != '.' || dot) break;
            dot = true;
            continue;
        }
        any = true;
        frac += dot;
        if (used < 19) {
            w = w * 10 + d;
            used += w != 0;
            exp -= dot;
        } else {
            exp += !dot;
            if (d) cut = true;
        }
    }
    if (!any) return false;
    const char *last = p;
    int64_t given = 0;
    if (p < end) {
        if ((*p | 0x20) != 'e') return false;
        bool eneg = false;
        if (++p < end && (*p == '-' || *p == '+')) eneg = *p++ == '-';
        if (p == end) return false;
        for (; p < end; p++) {
            unsigned d = (unsigned char)(*p - '0');
            if (d > 9) return false;
            if (given < 1000000000000000) given = given * 10 + d;
        }
        if (eneg) given = -given;
        exp += given;
    }
    double v;
    if (!w) {
        v = 0;
    } else if (exp > 308) {
        v = __builtin_inf();
    } else if (exp < WR_P10_MIN) {
        v = 0; /* below 2^64 * 10^-343, less than half of the smallest double */
#if defined(__FLT_EVAL_METHOD__) && __FLT_EVAL_METHOD__ == 0
    } else if (!cut && w <= 1ull << 53 && exp >= -22 && exp <= 22) {
        /* Both numbers are exact, so the one operation rounds correctly. */
        static const double pow10[23] = {1e0,  1e1,  1e2,  1e3,  1e4,  1e5,  1e6,  1e7,  1e8,  1e9,  1e10, 1e11,
                                         1e12, 1e13, 1e14, 1e15, 1e16, 1e17, 1e18, 1e19, 1e20, 1e21, 1e22};
        v = exp < 0 ? (double)w / pow10[-exp] : (double)w * pow10[exp];
#endif
    } else {
        /* Product with a 128-bit power of ten: gives an upper and a lower bound. Nearly always both
         * round to the same double. */
        int k = (int)exp, z = __builtin_clzll(w);
        uint64_t gh, gl, p2, p1, p0, carry, n = w << z;
        wr_pow10_u128(k, &gh, &gl);
        p0 = wr_mul128(n, gl, &carry);
        p1 = wr_mul128(n, gh, &p2);
        p1 += carry;
        p2 += p1 < carry;
        int e = wr_log2_pow10(k) - 127 - z + 64;
        if (!cut && k >= 0 && k <= 55) { /* the power is exact */
            v = wr_round_u128(p2, p1, p0 != 0, e);
        } else {
            uint64_t l1 = p1 - 1, l2 = p2 - (p1 == 0), u1 = p1 + 1, u2 = p2 + (p1 == ~0ull);
            if (cut) u2 += 1ull << z; /* the digits cut off add less than 1 to w */
            double lo = wr_round_u128(l2, l1, true, e), hi;
            hi = u2 < p2 ? wr_round_u128(1ull << 63, 0, true, e + 1) : wr_round_u128(u2, u1, true, e);
            v = lo;
            if (lo != hi) v = wr_parse_exact(first, last, given - frac, lo);
        }
    }
    *out = neg ? -v : v;
    return true;
}

static bool wr_parse_float(const wr_str *s, double *out) {
    const char *p, *end;
    wr_trim_spaces(s, &p, &end);
    size_t n = (size_t)(end - p);
    if (!wr_memchr(p, '_', n)) return wr_parse_float_text(p, end, out);
    /* Like in literals and in wr_parse_int: one underscore between two digits, not in the exponent. */
    char *copy = (char *)wr_alloc(n), *q = copy;
    bool ok = true, exponent = false;
    for (const char *c = p; c < end && ok; c++) {
        if (*c == '_') {
            ok = !exponent && c > p && c + 1 < end && (unsigned char)(c[-1] - '0') <= 9 && (unsigned char)(c[1] - '0') <= 9;
        } else {
            exponent |= (*c | 0x20) == 'e';
            *q++ = *c;
        }
    }
    ok = ok && wr_parse_float_text(copy, q, out);
    wr_free(copy, n);
    return ok;
}

/* ------------------------------------------------------------------------------------ hashing */

static int64_t wr_hash_f64(double v) {
    if (v == 0) v = 0; /* -0.0 */
    if (v != v) return 1;
    return wr_hash_i64((int64_t)wr_f64_bits(v));
}

static int64_t wr_hash_combine(int64_t a, int64_t b) {
    return (int64_t)(wr_mix64((wr_rotl((uint64_t)a, 23) ^ (uint64_t)b) * WR_MIX + 1) >> 11);
}

/* --------------------------------------------------------------------------------------- math */

#if defined(WR_WASM)

#define WR_HOST(name) __attribute__((import_module("env"), import_name(#name))) extern
#define WR_MATH1(fn) \
    WR_HOST(wr_host_##fn) double wr_host_##fn(double x); \
    static double wr_##fn(double x) { return wr_host_##fn(x); }
#define WR_MATH2(fn) \
    WR_HOST(wr_host_##fn) double wr_host_##fn(double x, double y); \
    static double wr_##fn(double x, double y) { return wr_host_##fn(x, y); }

#else

#define WR_MATH1(fn) static double wr_##fn(double x) { return fn(x); }
#define WR_MATH2(fn) static double wr_##fn(double x, double y) { return fn(x, y); }
#endif

#if defined(WR_WASM) || defined(WR_TEST_FMOD)
/* Exact, like fmod of every libm: long division of the significands, 11 bits at a time. */
static double wr_fmod(double x, double y) {
    const uint64_t one = 1ull << 52, inf = 0x7FFull << 52;
    uint64_t a = wr_f64_bits(x), b = wr_f64_bits(y) & ~(1ull << 63), sign = a & 1ull << 63;
    a ^= sign;
    if (!b || a >= inf || b > inf) return __builtin_nan("");
    if (a < b) return x;
    int ea = (int)(a >> 52), eb = (int)(b >> 52);
    uint64_t ma, mb;
    if (ea) {
        ma = (a & (one - 1)) | one;
    } else {
        int z = __builtin_clzll(a) - 11;
        ma = a << z;
        ea = 1 - z;
    }
    if (eb) {
        mb = (b & (one - 1)) | one;
    } else {
        int z = __builtin_clzll(b) - 11;
        mb = b << z;
        eb = 1 - z;
    }
    uint64_t r = ma % mb;
    for (int n = ea - eb; n > 0 && r;) {
        int k = n < 11 ? n : 11;
        r = (r << k) % mb;
        n -= k;
    }
    if (!r) return wr_f64_from_bits(sign);
    int z = __builtin_clzll(r) - 11;
    r <<= z;
    eb -= z;
    r = eb > 0 ? (r - one) | (uint64_t)eb << 52 : r >> (1 - eb);
    return wr_f64_from_bits(r | sign);
}
#else
WR_MATH2(fmod)
#endif

WR_MATH1(sin)
WR_MATH1(cos)
WR_MATH1(tan)
WR_MATH1(asin)
WR_MATH1(acos)
WR_MATH1(atan)
WR_MATH1(sinh)
WR_MATH1(cosh)
WR_MATH1(tanh)
WR_MATH1(exp)
WR_MATH1(log)
WR_MATH1(log2)
WR_MATH1(log10)
WR_MATH2(atan2)
WR_MATH2(pow)

/* The quotient was rounded to the integer `q`, which can be one too many: 1.0 div 0.1 is 9. */
static WR_NOINLINE double wr_fdiv_exact(double a, double b, double q) {
    if (b == 0 || a - a != 0 || (!(wr_f64_bits(b) << 12) && b - b == 0)) return q; /* powers of two are exact */
    double m = wr_fmod(a, b), d = (a - m) / b;
    if (m != 0 && (b < 0) != (m < 0)) d -= 1;
    double f = wr_floor(d);
    if (d - f > 0.5) f += 1;
    return f == 0 ? __builtin_copysign(0.0, a / b) : f;
}

/* The rounding mode is never changed, so that this rounds halves to even; an instruction on most CPUs. */
static double wr_round_even(double x) { return __builtin_rint(x); }

/* ------------------------------------------------------------------------------------- output */

#if defined(WR_WASM)
#define WR_OUT_SIZE 16384
#else
#define WR_OUT_SIZE 65536
#endif

static char wr_out_buf[WR_OUT_SIZE];
static wr_len wr_out_len;
/* What stdout is: 0 not known yet, 1 a file or pipe, 2 a terminal, 3 watched by `wear test`, which may end the program at
 * any time and shows what it has printed until then. */
static int wr_out_kind;
static bool wr_out_failed;

static bool wr_sys_write(int fd, const char *bytes, wr_len len);
static bool wr_sys_is_terminal(int fd);
static bool wr_sys_is_tested(void);

static void wr_flush(void) {
    if (!wr_out_len) return;
    wr_len n = wr_out_len;
    wr_out_len = 0;
    if (!wr_sys_write(1, wr_out_buf, n)) wr_out_failed = true;
}

static WR_NOINLINE void wr_write_slow(int fd, const char *bytes, wr_len len) {
    if (fd != 1) {
        wr_flush();
        wr_sys_write(2, bytes, len);
        return;
    }
    if (!wr_out_kind) wr_out_kind = wr_sys_is_terminal(1) ? 2 : wr_sys_is_tested() ? 3 : 1;
    if (len > WR_OUT_SIZE - wr_out_len) wr_flush();
    if (len > WR_OUT_SIZE) {
        if (!wr_sys_write(1, bytes, len)) wr_out_failed = true;
        return;
    }
    memcpy(wr_out_buf + wr_out_len, bytes, (size_t)len);
    wr_out_len += len;
    if (wr_out_kind == 3 || (wr_out_kind == 2 && wr_memchr(bytes, '\n', (size_t)len))) wr_flush();
}

static void wr_write(int fd, const char *bytes, wr_len len) {
    if (len <= 0) return;
    if (WR_LIKELY(fd == 1 && wr_out_kind == 1 && len <= WR_OUT_SIZE - wr_out_len)) {
        wr_copy(wr_out_buf + wr_out_len, bytes, (size_t)len);
        wr_out_len += len;
        return;
    }
    wr_write_slow(fd, bytes, len);
}

static void wr_write_i64(int fd, int64_t v) {
    char buf[WR_INT_BUF];
    wr_write(fd, buf, wr_fmt_i64(buf, v));
}
static void wr_write_u64(int fd, uint64_t v) {
    char buf[WR_INT_BUF];
    wr_write(fd, buf, wr_fmt_u64(buf, v));
}
static void wr_write_f64(int fd, double v) {
    char buf[WR_FLOAT_BUF];
    wr_write(fd, buf, wr_fmt_f64(buf, v));
}
static void wr_write_f32(int fd, float v) {
    char buf[WR_FLOAT_BUF];
    wr_write(fd, buf, wr_fmt_f32(buf, v));
}

static void wr_report_leaks(void) {
#if defined(WR_DEBUG)
    if (wr_live_objects > 0) {
        char num[WR_INT_BUF];
        int n = wr_fmt_i64(num, wr_live_objects);
        wr_write(2, "leak: ", 6);
        wr_write(2, num, n);
        const char *rest = " objects still alive (reference cycle? use `weak`)\n";
        wr_write(2, rest, (wr_len)strlen(rest));
    }
#endif
}

#if !defined(WR_WASM)

/* A failing disk or a full pipe must not look like success. */
static void wr_check_output(void) {
    if (!wr_out_failed) return;
    static const char msg[] = "error: cannot write to the standard output\n";
    wr_sys_write(2, msg, sizeof msg - 1);
    wr_sys_exit(1);
}

static void wr_rt_finish(void) {
    wr_flush();
    wr_check_output();
    wr_report_leaks();
}

_Noreturn static void wr_exit(int64_t code) {
    wr_flush();
    if (code == 0) wr_check_output();
    wr_sys_exit((int)(code & 0xFFFFFFFF));
}

/* ----------------------------------------------------------------------------- standard input */

static char wr_in_buf[65536];
static int64_t wr_in_at, wr_in_end;
static bool wr_in_done;

/* Reads up to `size` bytes from stdin; 0 at the end of the input or on an error. */
static int64_t wr_sys_read(char *buf, int64_t size);

/* The line end is \n or \r\n. */
static wr_str *wr_read_line(bool keep) {
    wr_str *line = NULL;
    wr_flush();
    for (;;) {
        if (wr_in_at == wr_in_end) {
            wr_in_at = 0;
            wr_in_end = wr_in_done ? 0 : wr_sys_read(wr_in_buf, (int64_t)sizeof wr_in_buf);
            if (wr_in_end <= 0) {
                wr_in_end = 0;
                wr_in_done = true;
                if (!line) return NULL;
                break;
            }
        }
        const char *p = wr_in_buf + wr_in_at;
        int64_t n = wr_in_end - wr_in_at;
        const char *nl = wr_memchr(p, '\n', (size_t)n);
        int64_t part = nl ? nl - p : n;
        wr_in_at += nl ? part + 1 : part;
        if (nl && !line && !(keep && part && p[part - 1] == '\r')) { /* usual case: the whole line is in the buffer */
            if (part && p[part - 1] == '\r') part--;
            return wr_str_from_bytes(p, (wr_len)(part + keep));
        }
        if (!line) line = wr_str_reserve(0, 0, part);
        if (line->len + part > line->cap) line = wr_str_grow(line, line->len + part);
        memcpy(line->data + line->len, p, (size_t)part);
        line->len += (wr_len)part;
        line->data[line->len] = 0;
        if (!nl) continue;
        if (line->len && line->data[line->len - 1] == '\r') line->len--;
        if (keep) {
            if (line->len == line->cap) line = wr_str_grow(line, (int64_t)line->len + 1);
            line->data[line->len++] = '\n';
        }
        line->data[line->len] = 0;
        break;
    }
    return wr_str_adopt(line);
}

#endif

static int wr_file_errno;
static int64_t wr_file_error(void) { return wr_file_errno; }

/* ================================================================================ platforms */

#if defined(WR_WASM)

/* Functions of the host (runtime/js/wasm_loader.js). Those that produce text return its number of bytes,
 * or -1, and keep the bytes until wr_host_take copies them to `dst`. */
WR_HOST(wr_host_write) void wr_host_write(int fd, const char *bytes, int len);
WR_HOST(wr_host_is_terminal) int wr_host_is_terminal(int fd);
WR_HOST(wr_host_read_line) int wr_host_read_line(int keep);
WR_HOST(wr_host_take) void wr_host_take(char *dst);
WR_HOST(wr_host_read_file) int wr_host_read_file(const char *path, int len);
WR_HOST(wr_host_write_file) int wr_host_write_file(const char *path, int path_len, const char *text, int len, int how);
WR_HOST(wr_host_file_error) int wr_host_file_error(void);
WR_HOST(wr_host_file_exists) int wr_host_file_exists(const char *path, int len);
WR_HOST(wr_host_remove_file) int wr_host_remove_file(const char *path, int len);
WR_HOST(wr_host_make_dir) int wr_host_make_dir(const char *path, int len);
WR_HOST(wr_host_list_dir) int wr_host_list_dir(const char *path, int len);
WR_HOST(wr_host_arg_count) int wr_host_arg_count(void);
WR_HOST(wr_host_arg) int wr_host_arg(int i);
WR_HOST(wr_host_env) int wr_host_env(const char *name, int len);
WR_HOST(wr_host_time_now) double wr_host_time_now(void);
WR_HOST(wr_host_time_mono) double wr_host_time_mono(void);
WR_HOST(wr_host_sleep) void wr_host_sleep(double seconds);
WR_HOST(wr_host_entropy) int wr_host_entropy(void);
WR_HOST(wr_host_exit) _Noreturn void wr_host_exit(int code);

/* The loader calls this after every callback, so that output of a program that only reacts to events
 * is not held back. */
__attribute__((export_name("wr_rt_flush"))) void wr_rt_flush(void) { wr_flush(); }

static bool wr_sys_write(int fd, const char *bytes, wr_len len) {
    wr_host_write(fd, bytes, (int)len);
    return true;
}
static bool wr_sys_is_terminal(int fd) { return wr_host_is_terminal(fd); }
static bool wr_sys_is_tested(void) { return wr_host_env("WEAR_TEST", 9) >= 0; }
_Noreturn static void wr_sys_exit(int code) { wr_host_exit(code); }

static wr_str *wr_host_bytes(int len) {
    if (len < 0) return NULL;
    wr_str *s = wr_str_reserve(len, len, len);
    wr_host_take(s->data);
    return s;
}
static wr_str *wr_host_text(int len) {
    if (!len) return wr_empty;
    wr_str *s = wr_host_bytes(len);
    return s ? wr_str_adopt(s) : NULL;
}

static void wr_rt_init(int argc, char **argv) { (void)argc; (void)argv; }
static void wr_rt_finish(void) {
    wr_flush();
    wr_report_leaks();
}
_Noreturn static void wr_exit(int64_t code) {
    wr_flush();
    wr_sys_exit((int)code);
}

static wr_str *wr_read_line(bool keep) {
    wr_flush();
    return wr_host_text(wr_host_read_line(keep));
}
/* The loader keeps the reason. */
static bool wr_asked(int ok) {
    if (!ok) wr_file_errno = wr_host_file_error();
    return ok;
}
static wr_str *wr_load_file(const wr_str *path) {
    int len = wr_host_read_file(path->data, path->len);
    return wr_asked(len >= 0) ? wr_host_bytes(len) : NULL;
}
static bool wr_store_file(const wr_str *path, const char *data, wr_len len, int64_t how) {
    return wr_asked(wr_host_write_file(path->data, path->len, data, len, (int)how));
}
static bool wr_file_exists(const wr_str *path) { return wr_host_file_exists(path->data, path->len); }
static bool wr_remove_file(const wr_str *path) { return wr_asked(wr_host_remove_file(path->data, path->len)); }
static bool wr_make_dir(const wr_str *path) { return wr_asked(wr_host_make_dir(path->data, path->len)); }
static wr_str *wr_list_dir_joined(const wr_str *path) {
    int len = wr_host_list_dir(path->data, path->len);
    return wr_asked(len >= 0) ? wr_host_text(len) : NULL;
}
static int64_t wr_arg_count(void) { return wr_host_arg_count(); }
static wr_str *wr_arg_at(int64_t i) {
    wr_str *s = wr_host_text(wr_host_arg((int)i));
    return s ? s : wr_empty;
}
static wr_str *wr_env(const wr_str *name) { return wr_host_text(wr_host_env(name->data, name->len)); }
static int64_t wr_entropy(void) { return (uint32_t)wr_host_entropy(); }
static double wr_time_now(void) { return wr_host_time_now(); }
static double wr_time_mono(void) { return wr_host_time_mono(); }
static void wr_sleep(double seconds) {
    wr_flush();
    if (seconds > 0) wr_host_sleep(seconds);
}

#else /* native */

static int wr_argc;
static char **wr_argv; /* UTF-8 on every system */

static int64_t wr_arg_count(void) { return wr_argc > 1 ? wr_argc - 1 : 0; }
static wr_str *wr_arg_at(int64_t i) {
    return i >= 0 && i < wr_arg_count() ? wr_str_from_cstr(wr_argv[i + 1]) : wr_empty;
}

/* Names of a directory while it is read: the texts one after another, each with a NUL. */
typedef struct { char *text; size_t len, cap; const char **names; size_t count; } wr_names;

static bool wr_names_add(wr_names *l, const char *name) {
    size_t n = strlen(name) + 1;
    if (!strcmp(name, ".") || !strcmp(name, "..")) return true;
    if (l->len + n > l->cap) {
        size_t cap = l->cap * 2 + n + 1024;
        char *t = (char *)realloc(l->text, cap);
        if (!t) return false;
        l->text = t;
        l->cap = cap;
    }
    memcpy(l->text + l->len, name, n);
    l->len += n;
    l->count++;
    return true;
}

static int wr_names_cmp(const void *a, const void *b) {
    return strcmp(*(const char *const *)a, *(const char *const *)b);
}

/* Sorts, joins and releases the list. */
static wr_str *wr_names_finish(wr_names *l) {
    wr_str *s = NULL;
    if (!l->count) {
        s = wr_empty;
    } else if ((l->names = (const char **)malloc(l->count * sizeof *l->names))) {
        const char *p = l->text;
        for (size_t i = 0; i < l->count; i++, p += strlen(p) + 1) l->names[i] = p;
        qsort((void *)l->names, l->count, sizeof *l->names, wr_names_cmp);
        int64_t len = (int64_t)l->len - 1;
        s = wr_str_reserve(len, len, len);
        char *d = s->data;
        for (size_t i = 0; i < l->count; i++) {
            size_t n = strlen(l->names[i]) + (i + 1 < l->count);
            memcpy(d, l->names[i], n);
            d += n;
        }
        s = wr_str_adopt(s);
        free((void *)l->names);
    }
    free(l->text);
    return s;
}

/* A path with a NUL inside would silently name another file. */
WR_INLINE bool wr_path_ok(const wr_str *path) {
    if (strlen(path->data) == (size_t)path->len) return true;
    errno = EINVAL;
    return false;
}

/* What `atexit` would do, for the end below that skips it. */
static void (*wr_at_end)(void) __attribute__((unused));

_Noreturn static void wr_sys_exit(int code) {
#if defined(__SANITIZE_ADDRESS__)
#define WR_ASAN 1
#elif defined(__has_feature)
#if __has_feature(address_sanitizer)
#define WR_ASAN 1
#endif
#endif
#if defined(WR_ASAN)
    if (wr_at_end) wr_at_end();
    fflush(NULL); /* ending in the middle of a program is no leak */
    _Exit(code);
#else
    exit(code);
#endif
}

static const char wr_overflow_text[] = "panic: stack overflow (infinite recursion?)\n";

#if defined(_WIN32)
/* ---------------------------------------------------------------------------------- Windows */

/* RtlGenRandom; the documented name is a macro in headers that not every SDK has. */
__declspec(dllimport) BOOLEAN NTAPI SystemFunction036(PVOID buffer, ULONG len);

static HANDLE wr_handle(int fd) {
    return GetStdHandle(fd == 0 ? STD_INPUT_HANDLE : fd == 1 ? STD_OUTPUT_HANDLE : STD_ERROR_HANDLE);
}
static bool wr_is_console(HANDLE h) {
    DWORD mode;
    return GetConsoleMode(h, &mode) != 0;
}
static bool wr_sys_is_terminal(int fd) { return wr_is_console(wr_handle(fd)); }
static bool wr_sys_is_tested(void) { return GetEnvironmentVariableW(L"WEAR_TEST", NULL, 0) != 0; }

/* UTF-16 text for the W functions, NULL when that is impossible; release with free. */
static wchar_t *wr_wide(const wr_str *s) {
    if (!wr_path_ok(s) || s->len > 1 << 20) {
        SetLastError(ERROR_INVALID_PARAMETER);
        return NULL;
    }
    wchar_t *w = (wchar_t *)malloc(((size_t)s->len + 1) * sizeof(wchar_t));
    if (!w) return NULL;
    int n = s->len ? MultiByteToWideChar(CP_UTF8, 0, s->data, (int)s->len, w, (int)s->len) : 0;
    w[n] = 0;
    return w;
}
/* UTF-8 text, release with free. Lone surrogates become U+FFFD. */
static char *wr_narrow(const wchar_t *w) {
    int n = WideCharToMultiByte(CP_UTF8, 0, w, -1, NULL, 0, NULL, NULL);
    char *s = (char *)malloc(n > 0 ? (size_t)n : 1);
    if (!s) wr_oom();
    if (n <= 0 || !WideCharToMultiByte(CP_UTF8, 0, w, -1, s, n, NULL, NULL)) *s = 0;
    return s;
}

/* Notes why a file operation failed. Every system uses the numbers of Linux. */
static bool wr_file_failed(void) {
    switch (GetLastError()) {
        case ERROR_FILE_NOT_FOUND: case ERROR_PATH_NOT_FOUND: case ERROR_INVALID_NAME: case ERROR_BAD_NETPATH:
        case ERROR_BAD_PATHNAME: case ERROR_INVALID_DRIVE: wr_file_errno = 2; break;
        case ERROR_ACCESS_DENIED: case ERROR_SHARING_VIOLATION: case ERROR_LOCK_VIOLATION: case ERROR_WRITE_PROTECT:
            wr_file_errno = 13; break;
        case ERROR_FILE_EXISTS: case ERROR_ALREADY_EXISTS: wr_file_errno = 17; break;
        case ERROR_NOT_SAME_DEVICE: wr_file_errno = 18; break;
        case ERROR_DIRECTORY: wr_file_errno = 20; break;
        case ERROR_TOO_MANY_OPEN_FILES: wr_file_errno = 24; break;
        case ERROR_NOT_ENOUGH_MEMORY: case ERROR_OUTOFMEMORY: wr_file_errno = 12; break;
        case ERROR_DISK_FULL: case ERROR_HANDLE_DISK_FULL: wr_file_errno = 28; break;
        case ERROR_BROKEN_PIPE: case ERROR_NO_DATA: wr_file_errno = 32; break;
        case ERROR_FILENAME_EXCED_RANGE: wr_file_errno = 36; break;
        case ERROR_DIR_NOT_EMPTY: wr_file_errno = 39; break;
        case ERROR_PRIVILEGE_NOT_HELD: wr_file_errno = 1; break;
        default: wr_file_errno = 22;
    }
    return false;
}

/* The same for opening and removing, where Windows is less exact than other systems: it denies access to a folder,
 * and finds nothing at `a.txt/b`. */
static bool wr_open_failed(const wr_str *path) {
    wr_file_failed();
    wchar_t *w = wr_file_errno == 13 || wr_file_errno == 2 ? wr_wide(path) : NULL;
    if (!w) return false;
    if (wr_file_errno == 13) {
        DWORD a = GetFileAttributesW(w);
        if (a != INVALID_FILE_ATTRIBUTES && a & FILE_ATTRIBUTE_DIRECTORY) wr_file_errno = 21;
    } else {
        for (size_t i = wcslen(w); i-- > 1;) {
            if (w[i] != L'/' && w[i] != L'\\') continue;
            w[i] = 0;
            DWORD a = GetFileAttributesW(w);
            if (a == INVALID_FILE_ATTRIBUTES) continue;
            if (!(a & FILE_ATTRIBUTE_DIRECTORY)) wr_file_errno = 20;
            break;
        }
    }
    free(w);
    return false;
}

static bool wr_sys_write(int fd, const char *bytes, wr_len len) {
    HANDLE h = wr_handle(fd);
    if (!h || h == INVALID_HANDLE_VALUE) return true; /* a GUI program has no output */
    bool console = wr_is_console(h);
    while (len > 0) {
        DWORD done;
        if (console) { /* independent of the code page of the console */
            wchar_t w[4096];
            int n = len > 4096 ? 4096 : (int)len;
            if (n < len)
                while (n > 1 && wr_is_cont(bytes[n])) n--;
            int k = MultiByteToWideChar(CP_UTF8, 0, bytes, n, w, 4096);
            for (int at = 0; at < k; at += (int)done)
                if (!WriteConsoleW(h, w + at, (DWORD)(k - at), &done, NULL) || !done) return false;
            done = (DWORD)n;
        } else if (!WriteFile(h, bytes, len > 1 << 30 ? 1u << 30 : (DWORD)len, &done, NULL) || !done) {
            return false;
        }
        bytes += done;
        len -= (wr_len)done;
    }
    return true;
}

static int64_t wr_sys_read(char *buf, int64_t size) {
    HANDLE h = wr_handle(0);
    DWORD n = 0;
    if (wr_is_console(h)) {
        wchar_t w[2048];
        if (!ReadConsoleW(h, w, 2047, &n, NULL)) return 0;
        /* A pair of surrogates may be cut in two: fetch the second half. */
        if (n && (w[n - 1] & 0xFC00) == 0xD800) {
            DWORD more = 0;
            if (ReadConsoleW(h, w + n, 1, &more, NULL)) n += more;
        }
        if (n && w[0] == 26) return 0; /* Ctrl+Z */
        return n ? WideCharToMultiByte(CP_UTF8, 0, w, (int)n, buf, (int)size, NULL, NULL) : 0;
    }
    return ReadFile(h, buf, (DWORD)size, &n, NULL) ? (int64_t)n : 0;
}

/* A vectored handler, because it runs before the ones that the C library installs. */
static LONG WINAPI wr_on_exception(EXCEPTION_POINTERS *info) {
    if (info->ExceptionRecord->ExceptionCode != EXCEPTION_STACK_OVERFLOW) return EXCEPTION_CONTINUE_SEARCH;
    wr_flush();
    DWORD done;
    WriteFile(wr_handle(2), wr_overflow_text, sizeof wr_overflow_text - 1, &done, NULL);
    TerminateProcess(GetCurrentProcess(), 101);
    return EXCEPTION_CONTINUE_SEARCH;
}

static void wr_rt_init(int argc, char **argv) {
    ULONG reserve = 128 * 1024; /* room for the handler after the overflow */
    SetThreadStackGuarantee(&reserve);
    AddVectoredExceptionHandler(1, wr_on_exception);
    /* argv of main is in the ANSI code page and loses characters. */
    int n = 0;
    LPWSTR *w = CommandLineToArgvW(GetCommandLineW(), &n);
    char **list = w ? (char **)malloc(((size_t)n + 1) * sizeof(char *)) : NULL;
    if (!list) {
        wr_argc = argc;
        wr_argv = argv;
        return;
    }
    for (int i = 0; i < n; i++) list[i] = wr_narrow(w[i]);
    list[n] = NULL;
    LocalFree(w);
    wr_argc = n;
    wr_argv = list;
}

static wr_str *wr_env(const wr_str *name) {
    wchar_t *w = wr_wide(name);
    if (!w) return NULL;
    wr_str *r = NULL;
    SetLastError(0);
    DWORD n = GetEnvironmentVariableW(w, NULL, 0);
    if (n) {
        wchar_t *v = (wchar_t *)malloc(n * sizeof(wchar_t));
        if (v) {
            DWORD got = GetEnvironmentVariableW(w, v, n);
            if (got < n) { /* otherwise it changed in between */
                v[got] = 0;
                char *s = wr_narrow(v);
                r = wr_str_from_cstr(s);
                free(s);
            }
            free(v);
        }
    } else if (GetLastError() == 0) {
        r = wr_empty; /* set, but empty */
    }
    free(w);
    return r;
}

static double wr_time_now(void) {
    FILETIME t;
    GetSystemTimeAsFileTime(&t);
    uint64_t v = (uint64_t)t.dwHighDateTime << 32 | t.dwLowDateTime; /* 100 ns since 1601 */
    return (double)(int64_t)(v - 116444736000000000ull) / 1e7;
}
static double wr_time_mono(void) {
    LARGE_INTEGER now, freq;
    QueryPerformanceCounter(&now);
    QueryPerformanceFrequency(&freq);
    int64_t f = freq.QuadPart ? freq.QuadPart : 1;
    return (double)(now.QuadPart / f) + (double)(now.QuadPart % f) / (double)f;
}
static void wr_sleep(double seconds) {
    wr_flush();
    if (!(seconds > 0)) return;
    if (seconds > 2e6) seconds = 2e6;
    Sleep((DWORD)(seconds * 1000 + 0.5));
}

static wr_str *wr_load_file(const wr_str *path) {
    wchar_t *w = wr_wide(path);
    if (!w) return wr_file_failed(), NULL;
    HANDLE h = CreateFileW(w, GENERIC_READ, FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE, NULL, OPEN_EXISTING,
                           FILE_ATTRIBUTE_NORMAL, NULL);
    free(w);
    if (h == INVALID_HANDLE_VALUE) return wr_open_failed(path), NULL;
    LARGE_INTEGER size;
    if (!GetFileSizeEx(h, &size)) size.QuadPart = 0;
    wr_str *s = wr_str_reserve(0, 0, size.QuadPart + 1);
    for (;;) {
        DWORD n = 0;
        if (s->len == s->cap) s = wr_str_grow(s, (int64_t)s->len + 4096);
        int64_t room = s->cap - s->len;
        if (!ReadFile(h, s->data + s->len, room > 1 << 30 ? 1u << 30 : (DWORD)room, &n, NULL)) {
            if (GetLastError() == ERROR_BROKEN_PIPE) break;
            wr_file_failed();
            CloseHandle(h);
            wr_str_free(s);
            return NULL;
        }
        if (!n) break;
        s->len += (wr_len)n;
    }
    CloseHandle(h);
    s->data[s->len] = 0;
    return s;
}

static bool wr_store_file(const wr_str *path, const char *p, wr_len len, int64_t how) {
    wchar_t *w = wr_wide(path);
    if (!w) return wr_file_failed();
    HANDLE h = CreateFileW(w, how == 1 ? FILE_APPEND_DATA : GENERIC_WRITE, FILE_SHARE_READ, NULL,
                           how == 1 ? OPEN_ALWAYS : how == 2 ? CREATE_NEW : CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, NULL);
    free(w);
    if (h == INVALID_HANDLE_VALUE) return wr_open_failed(path);
    int64_t left = len;
    bool ok = true;
    while (left && ok) {
        DWORD n = 0;
        ok = WriteFile(h, p, left > 1 << 30 ? 1u << 30 : (DWORD)left, &n, NULL) && n;
        p += n;
        left -= n;
    }
    if (!ok) wr_file_failed();
    return CloseHandle(h) && ok;
}

static bool wr_file_exists(const wr_str *path) {
    wchar_t *w = wr_wide(path);
    DWORD a = w ? GetFileAttributesW(w) : INVALID_FILE_ATTRIBUTES;
    bool ok = a != INVALID_FILE_ATTRIBUTES;
    if (ok && (a & FILE_ATTRIBUTE_REPARSE_POINT)) { /* these are the ones of the link, which may lead nowhere */
        HANDLE h = CreateFileW(w, 0, FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE, NULL, OPEN_EXISTING,
                               FILE_FLAG_BACKUP_SEMANTICS, NULL);
        if (h != INVALID_HANDLE_VALUE) CloseHandle(h);
        else ok = GetLastError() == 1920; /* there, but not to be opened: programs of the store */
    }
    free(w);
    return ok;
}
/* A symbolic link or a junction that leads to a folder. Folders of OneDrive have the same attribute and are none. */
static bool wr_is_folder_link(const wchar_t *w) {
    DWORD both = FILE_ATTRIBUTE_DIRECTORY | FILE_ATTRIBUTE_REPARSE_POINT, a = GetFileAttributesW(w);
    if (a == INVALID_FILE_ATTRIBUTES || (a & both) != both) return false;
    WIN32_FIND_DATAW data;
    HANDLE h = FindFirstFileW(w, &data);
    if (h == INVALID_HANDLE_VALUE) return false;
    FindClose(h);
    return data.dwReserved0 == IO_REPARSE_TAG_SYMLINK || data.dwReserved0 == IO_REPARSE_TAG_MOUNT_POINT;
}
/* Windows removes a link to a folder only as a folder. What it leads to stays. */
static bool wr_remove_file(const wr_str *path) {
    wchar_t *w = wr_wide(path);
    bool ok = (w && (wr_is_folder_link(w) ? RemoveDirectoryW(w) : DeleteFileW(w))) || wr_open_failed(path);
    free(w);
    return ok;
}
static bool wr_is_dir(const wchar_t *w) {
    DWORD a = GetFileAttributesW(w);
    return a != INVALID_FILE_ATTRIBUTES && (a & FILE_ATTRIBUTE_DIRECTORY);
}
/* Also creates missing parents. */
static bool wr_make_dir(const wr_str *path) {
    wchar_t *w = wr_wide(path);
    if (!w) return wr_file_failed();
    if (!CreateDirectoryW(w, NULL) && GetLastError() == ERROR_PATH_NOT_FOUND) {
        for (wchar_t *p = w; *p; p++) {
            if (p == w || (*p != L'/' && *p != L'\\')) continue;
            wchar_t c = *p;
            *p = 0;
            CreateDirectoryW(w, NULL);
            *p = c;
        }
        CreateDirectoryW(w, NULL);
    }
    wr_file_failed();
    bool ok = wr_is_dir(w);
    free(w);
    return ok;
}

static wr_str *wr_list_dir_joined(const wr_str *path) {
    static const char tail[] = "\\*";
    wr_str *t = wr_str_new(tail, 2), *pattern = path->len ? wr_str_concat2(path, t) : wr_str_retain(t);
    wchar_t *w = wr_wide(pattern);
    wr_str_release(t);
    wr_str_release(pattern);
    if (!w || !path->len) {
        free(w);
        wr_file_errno = 2;
        return NULL;
    }
    WIN32_FIND_DATAW data;
    HANDLE h = FindFirstFileW(w, &data);
    free(w);
    if (h == INVALID_HANDLE_VALUE) return wr_file_failed(), NULL;
    wr_names l = {0};
    bool ok = true;
    do {
        char *name = wr_narrow(data.cFileName);
        ok = wr_names_add(&l, name);
        free(name);
    } while (ok && FindNextFileW(h, &data));
    FindClose(h);
    if (!ok) {
        free(l.text);
        return NULL;
    }
    return wr_names_finish(&l);
}

static int64_t wr_entropy(void) {
    uint32_t v = 0;
    return SystemFunction036(&v, sizeof v) ? (int64_t)v : -1;
}

#else
/* ------------------------------------------------------------------------------------ POSIX */

static bool wr_sys_is_terminal(int fd) {
    int e = errno;
    bool r = isatty(fd);
    errno = e;
    return r;
}
static bool wr_sys_is_tested(void) { return getenv("WEAR_TEST") != NULL; }

/* Notes why a file operation failed. Every system uses the numbers of Linux. */
static bool wr_file_failed(void) {
    int e = errno;
#if !defined(__linux__)
    switch (e) {
        case EAGAIN: e = 11; break;
        case ENAMETOOLONG: e = 36; break;
        case ENOTEMPTY: e = 39; break;
        case ELOOP: e = 40; break;
        case ENOTSUP: e = 95; break;
        case ETIMEDOUT: e = 110; break;
    }
#endif
    wr_file_errno = e;
    return false;
}

/* Also runs inside the signal handler, so it uses nothing but system calls. */
static bool wr_sys_write(int fd, const char *bytes, wr_len len) {
    while (len > 0) {
        ssize_t n = write(fd, bytes, (size_t)len);
        if (n < 0) {
            if (errno == EINTR) continue;
            if (errno == EAGAIN || errno == EWOULDBLOCK) { /* somebody made the pipe non-blocking */
                struct pollfd p = {.fd = fd, .events = POLLOUT, .revents = 0};
                poll(&p, 1, -1);
                continue;
            }
            return false;
        }
        bytes += n;
        len -= (wr_len)n;
    }
    return true;
}

static int64_t wr_sys_read(char *buf, int64_t size) {
    for (;;) {
        ssize_t n = read(0, buf, (size_t)size);
        if (n >= 0) return n;
        if (errno == EAGAIN || errno == EWOULDBLOCK) {
            struct pollfd p = {.fd = 0, .events = POLLIN, .revents = 0};
            poll(&p, 1, -1);
        } else if (errno != EINTR) {
            return 0;
        }
    }
}

#ifndef WR_STACK_SIZE
#define WR_STACK_SIZE (120l << 20)
#endif

static uintptr_t wr_stack_high, wr_stack_low;

static uintptr_t wr_signal_sp(void *context) {
#if defined(__linux__) && defined(__x86_64__)
    return (uintptr_t)((ucontext_t *)context)->uc_mcontext.gregs[REG_RSP];
#elif defined(__linux__) && defined(__aarch64__)
    return (uintptr_t)((ucontext_t *)context)->uc_mcontext.sp;
#elif defined(__APPLE__) && defined(__x86_64__)
    return (uintptr_t)((ucontext_t *)context)->uc_mcontext->__ss.__rsp;
#elif defined(__APPLE__) && defined(__aarch64__)
    return (uintptr_t)((ucontext_t *)context)->uc_mcontext->__ss.__sp;
#else
    (void)context;
    return 0;
#endif
}

/* Runs on its own stack, since the normal one is used up. */
static void wr_on_segv(int sig, siginfo_t *info, void *context) {
    uintptr_t at = (uintptr_t)info->si_addr, sp = wr_signal_sp(context);
    bool in_stack = at < wr_stack_high && at >= wr_stack_low;
    bool near_sp = sp && at >= sp - 65536 && at < sp + (1u << 20); /* any thread */
    if (in_stack || near_sp) {
        wr_flush();
        wr_sys_write(2, wr_overflow_text, sizeof wr_overflow_text - 1);
        _exit(101);
    }
    /* Something else, for example a bug in a C library: the instruction runs again and ends the process. */
    signal(sig, SIG_DFL);
}

static void wr_rt_init(int argc, char **argv) {
    wr_argc = argc;
    wr_argv = argv;

    struct rlimit lim;
    uintptr_t here = (uintptr_t)__builtin_frame_address(0);
    if (getrlimit(RLIMIT_STACK, &lim) == 0) {
        rlim_t want = WR_STACK_SIZE;
        if (lim.rlim_max != RLIM_INFINITY && lim.rlim_max < want) want = lim.rlim_max;
        if (lim.rlim_cur != RLIM_INFINITY && lim.rlim_cur < want) {
            struct rlimit more = {.rlim_cur = want, .rlim_max = lim.rlim_max};
            if (setrlimit(RLIMIT_STACK, &more) == 0) lim = more;
        }
        /* The environment and the arguments are above this frame. */
        wr_stack_high = here + 65536;
        if (lim.rlim_cur != RLIM_INFINITY) {
            uintptr_t size = (uintptr_t)lim.rlim_cur + (2u << 20);
            wr_stack_low = here > size ? here - size : 0;
        } else {
            wr_stack_low = wr_stack_high; /* only the stack pointer tells */
        }
    }

    static char alt[65536] __attribute__((aligned(16)));
    stack_t ss = {.ss_sp = alt, .ss_size = sizeof alt, .ss_flags = 0};
    if (sigaltstack(&ss, NULL) == 0) {
        struct sigaction sa;
        memset(&sa, 0, sizeof sa);
        sa.sa_sigaction = wr_on_segv;
        sa.sa_flags = SA_SIGINFO | SA_ONSTACK;
        sigemptyset(&sa.sa_mask);
        sigaction(SIGSEGV, &sa, NULL);
        sigaction(SIGBUS, &sa, NULL); /* macOS */
    }
}

static wr_str *wr_env(const wr_str *name) {
    if (!wr_path_ok(name)) return NULL;
    const char *v = getenv(name->data);
    return v ? wr_str_from_cstr(v) : NULL;
}

static double wr_clock(clockid_t id) {
    struct timespec t;
    if (clock_gettime(id, &t) != 0) return 0;
    return (double)t.tv_sec + (double)t.tv_nsec / 1e9;
}
static double wr_time_now(void) { return wr_clock(CLOCK_REALTIME); }
static double wr_time_mono(void) { return wr_clock(CLOCK_MONOTONIC); }

static void wr_sleep(double seconds) {
    wr_flush();
    if (!(seconds > 0)) return;
    if (seconds > 1e9) seconds = 1e9;
    struct timespec t;
    t.tv_sec = (time_t)seconds;
    t.tv_nsec = (long)((seconds - (double)t.tv_sec) * 1e9);
    if (t.tv_nsec > 999999999) t.tv_nsec = 999999999;
    while (nanosleep(&t, &t) != 0 && errno == EINTR) {}
}

static wr_str *wr_load_file(const wr_str *path) {
    if (!wr_path_ok(path)) return wr_file_failed(), NULL;
    int fd = open(path->data, O_RDONLY | O_CLOEXEC);
    if (fd < 0) return wr_file_failed(), NULL;
    struct stat st;
    /* The size is only a hint: it is 0 for pipes and files in /proc, and may change. */
    int64_t size = fstat(fd, &st) == 0 && S_ISREG(st.st_mode) ? (int64_t)st.st_size : 0;
    wr_str *s = wr_str_reserve(0, 0, size + 1);
    for (;;) {
        if (s->len == s->cap) s = wr_str_grow(s, (int64_t)s->len + 4096);
        int64_t room = s->cap - s->len;
        ssize_t n = read(fd, s->data + s->len, room > 1 << 30 ? 1u << 30 : (size_t)room);
        if (n < 0) {
            if (errno == EINTR) continue;
            wr_file_failed();
            close(fd);
            wr_str_free(s);
            return NULL;
        }
        if (!n) break;
        s->len += (wr_len)n;
    }
    close(fd);
    s->data[s->len] = 0;
    return s;
}

static bool wr_store_file(const wr_str *path, const char *data, wr_len len, int64_t how) {
    if (!wr_path_ok(path)) return wr_file_failed();
    int flags = O_WRONLY | O_CREAT | O_CLOEXEC | (how == 1 ? O_APPEND : how == 2 ? O_EXCL : O_TRUNC);
    int fd = open(path->data, flags, 0666);
    if (fd < 0) return wr_file_failed();
    bool ok = wr_sys_write(fd, data, len) || wr_file_failed();
    return (close(fd) == 0 || wr_file_failed()) && ok;
}

static bool wr_file_exists(const wr_str *path) {
    struct stat st;
    return wr_path_ok(path) && stat(path->data, &st) == 0;
}
static bool wr_remove_file(const wr_str *path) {
    return (wr_path_ok(path) && unlink(path->data) == 0) || wr_file_failed();
}

/* Also creates missing parents. */
static bool wr_make_dir(const wr_str *path) {
    if (!wr_path_ok(path)) return wr_file_failed();
    if (mkdir(path->data, 0777) != 0 && errno == ENOENT && path->len) {
        wr_str *t = wr_str_reserve(path->len, path->cps, path->len);
        memcpy(t->data, path->data, (size_t)path->len);
        for (char *p = t->data + 1; *p; p++) {
            if (*p != '/') continue;
            *p = 0;
            mkdir(t->data, 0777);
            *p = '/';
        }
        mkdir(t->data, 0777);
        wr_str_free(t);
    }
    wr_file_failed();
    struct stat st;
    return stat(path->data, &st) == 0 && S_ISDIR(st.st_mode);
}

static wr_str *wr_list_dir_joined(const wr_str *path) {
    DIR *d = wr_path_ok(path) ? opendir(path->data) : NULL;
    if (!d) return wr_file_failed(), NULL;
    wr_names l = {0};
    bool ok = true;
    for (struct dirent *e; ok && (e = readdir(d));) ok = wr_names_add(&l, e->d_name);
    closedir(d);
    if (!ok) {
        free(l.text);
        return NULL;
    }
    return wr_names_finish(&l);
}

static int64_t wr_entropy(void) {
    uint32_t v = 0;
    int fd = open("/dev/urandom", O_RDONLY | O_CLOEXEC);
    bool ok = fd >= 0 && read(fd, &v, sizeof v) == (ssize_t)sizeof v;
    if (fd >= 0) close(fd);
    return ok ? (int64_t)v : -1;
}

#endif
#endif

static wr_str *wr_read_file(const wr_str *path) {
    wr_str *s = wr_load_file(path);
    return s ? wr_str_adopt(s) : NULL;
}
static bool wr_write_file(const wr_str *path, const wr_str *text, int64_t how) {
    return wr_store_file(path, text->data, text->len, how);
}
