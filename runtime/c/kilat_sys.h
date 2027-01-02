/* The functions of libc that the runtime uses, made of system calls. With them kilat.c needs no library at all.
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

/* Macros in the headers of glibc from version 2.43 on, which keep the `const` of the argument */
#undef memchr
#undef strchr

#define WRK_INLINE static inline __attribute__((always_inline))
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

WRK_INLINE long wrk_call(long n, long a, long b, long c, long d, long e, long f) {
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
WRK_INLINE long wrk_result(long r) {
    if ((unsigned long)r < -4095ul) return r;
    wrk_errno = (int)-r;
    return -1;
}
#define WRK_SYS(...) WRK_SYS6(__VA_ARGS__, 0, 0, 0, 0, 0, 0)
#define WRK_SYS6(n, a, b, c, d, e, f, ...) \
    wrk_result(wrk_call(n, (long)(a), (long)(b), (long)(c), (long)(d), (long)(e), (long)(f)))

/* ------------------------------------------------------- bytes and texts */

/* In a loop: keeps the compiler from replacing it by a call of the function it is in. */
#define WRK_LOOP __asm__ volatile("" : : : "memory")
/* From this size on the instruction that fills by itself is faster than a loop. */
#define WRK_STOS_MIN 2048

WRK_INLINE __m128i wrk_get16(const void *p) { return _mm_loadu_si128((const __m128i *)p); }
WRK_INLINE void wrk_put16(void *p, __m128i x) { _mm_storeu_si128((__m128i *)p, x); }
/* One bit for each of 16 bytes that is equal */
WRK_INLINE unsigned wrk_equal16(__m128i a, __m128i b) { return (unsigned)_mm_movemask_epi8(_mm_cmpeq_epi8(a, b)); }

/* Everything up to 128 bytes is read before anything is written, so it does not matter whether the two overlap. */
void *memmove(void *to, const void *from, size_t n) {
    char *d = (char *)to;
    const char *s = (const char *)from;
    if (n <= 16) {
        if (n >= 8) {
            uint64_t a, b;
            __builtin_memcpy(&a, s, 8);
            __builtin_memcpy(&b, s + n - 8, 8);
            __builtin_memcpy(d, &a, 8);
            __builtin_memcpy(d + n - 8, &b, 8);
        } else if (n >= 4) {
            uint32_t a, b;
            __builtin_memcpy(&a, s, 4);
            __builtin_memcpy(&b, s + n - 4, 4);
            __builtin_memcpy(d, &a, 4);
            __builtin_memcpy(d + n - 4, &b, 4);
        } else if (n) {
            char a = s[0], b = s[n >> 1], c = s[n - 1];
            d[0] = a;
            d[n >> 1] = b;
            d[n - 1] = c;
        }
        return to;
    }
    if (n <= 32) {
        __m128i a = wrk_get16(s), b = wrk_get16(s + n - 16);
        wrk_put16(d, a);
        wrk_put16(d + n - 16, b);
        return to;
    }
    if (n <= 64) {
        __m128i a = wrk_get16(s), b = wrk_get16(s + 16), y = wrk_get16(s + n - 32), z = wrk_get16(s + n - 16);
        wrk_put16(d, a);
        wrk_put16(d + 16, b);
        wrk_put16(d + n - 32, y);
        wrk_put16(d + n - 16, z);
        return to;
    }
    if (n <= 128) {
        __m128i a = wrk_get16(s), b = wrk_get16(s + 16), c = wrk_get16(s + 32), e = wrk_get16(s + 48);
        __m128i w = wrk_get16(s + n - 64), x = wrk_get16(s + n - 48);
        __m128i y = wrk_get16(s + n - 32), z = wrk_get16(s + n - 16);
        wrk_put16(d, a);
        wrk_put16(d + 16, b);
        wrk_put16(d + 32, c);
        wrk_put16(d + 48, e);
        wrk_put16(d + n - 64, w);
        wrk_put16(d + n - 48, x);
        wrk_put16(d + n - 32, y);
        wrk_put16(d + n - 16, z);
        return to;
    }
    if ((uintptr_t)d - (uintptr_t)s >= n) { /* forwards: nothing is written that is still to be read */
        __m128i a = wrk_get16(s);
        __m128i w = wrk_get16(s + n - 64), x = wrk_get16(s + n - 48);
        __m128i y = wrk_get16(s + n - 32), z = wrk_get16(s + n - 16);
        /* `rep movsq` is slower for all sizes, at least on some processors. */
        for (size_t i = 16 - ((uintptr_t)d & 15); i < n - 64; i += 64) {
            __m128i p = wrk_get16(s + i), q = wrk_get16(s + i + 16);
            __m128i r = wrk_get16(s + i + 32), t = wrk_get16(s + i + 48);
            _mm_store_si128((__m128i *)(void *)(d + i), p);
            _mm_store_si128((__m128i *)(void *)(d + i + 16), q);
            _mm_store_si128((__m128i *)(void *)(d + i + 32), r);
            _mm_store_si128((__m128i *)(void *)(d + i + 48), t);
            WRK_LOOP;
        }
        wrk_put16(d, a);
        wrk_put16(d + n - 64, w);
        wrk_put16(d + n - 48, x);
        wrk_put16(d + n - 32, y);
        wrk_put16(d + n - 16, z);
    } else {
        __m128i a = wrk_get16(s), b = wrk_get16(s + 16), c = wrk_get16(s + 32), e = wrk_get16(s + 48);
        __m128i z = wrk_get16(s + n - 16);
        size_t i = n - (((uintptr_t)d + n) & 15);
        for (; i > 64; i -= 64) {
            __m128i p = wrk_get16(s + i - 64), q = wrk_get16(s + i - 48);
            __m128i r = wrk_get16(s + i - 32), t = wrk_get16(s + i - 16);
            _mm_store_si128((__m128i *)(void *)(d + i - 64), p);
            _mm_store_si128((__m128i *)(void *)(d + i - 48), q);
            _mm_store_si128((__m128i *)(void *)(d + i - 32), r);
            _mm_store_si128((__m128i *)(void *)(d + i - 16), t);
            WRK_LOOP;
        }
        wrk_put16(d + n - 16, z);
        wrk_put16(d, a);
        wrk_put16(d + 16, b);
        wrk_put16(d + 32, c);
        wrk_put16(d + 48, e);
    }
    return to;
}
void *memcpy(void *restrict to, const void *restrict from, size_t n) __attribute__((alias("memmove")));

void *memset(void *to, int c, size_t n) {
    char *d = (char *)to;
    if (n < 16) {
        uint64_t x = 0x0101010101010101ull * (unsigned char)c;
        if (n >= 8) {
            __builtin_memcpy(d, &x, 8);
            __builtin_memcpy(d + n - 8, &x, 8);
        } else if (n >= 4) {
            __builtin_memcpy(d, &x, 4);
            __builtin_memcpy(d + n - 4, &x, 4);
        } else if (n) {
            d[0] = d[n >> 1] = d[n - 1] = (char)c;
        }
        return to;
    }
    __m128i x = _mm_set1_epi8((char)c);
    wrk_put16(d, x);
    wrk_put16(d + n - 16, x);
    if (n <= 32) return to;
    wrk_put16(d + 16, x);
    wrk_put16(d + n - 32, x);
    if (n <= 64) return to;
    wrk_put16(d + n - 48, x);
    wrk_put16(d + n - 64, x);
    size_t i = 32 - ((uintptr_t)d & 15);
    if (n >= WRK_STOS_MIN) {
        char *at = d + i;
        size_t words = (n - i) / 8;
        uint64_t word = 0x0101010101010101ull * (unsigned char)c;
        __asm__ volatile("rep stosq" : "+D"(at), "+c"(words) : "a"(word) : "memory");
        return to;
    }
    for (; i < n - 64; i += 64) {
        _mm_store_si128((__m128i *)(void *)(d + i), x);
        _mm_store_si128((__m128i *)(void *)(d + i + 16), x);
        _mm_store_si128((__m128i *)(void *)(d + i + 32), x);
        _mm_store_si128((__m128i *)(void *)(d + i + 48), x);
        WRK_LOOP;
    }
    return to;
}

/* The order of two numbers whose first byte in memory is the one that counts most. Most texts that are compared are
 * equal: the processor guesses that at the jump, and goes on with the 0 before it has even loaded the texts. */
WRK_INLINE int wrk_order(uint64_t a, uint64_t b) {
    if (a == b) return 0;
    return __builtin_bswap64(a) < __builtin_bswap64(b) ? -1 : 1;
}
int memcmp(const void *a, const void *b, size_t n) {
    const unsigned char *x = (const unsigned char *)a, *y = (const unsigned char *)b;
    if (n < 16) {
        uint64_t p = 0, q = 0;
        if (n >= 8) {
            __builtin_memcpy(&p, x, 8);
            __builtin_memcpy(&q, y, 8);
            if (p != q) return wrk_order(p, q);
            __builtin_memcpy(&p, x + n - 8, 8);
            __builtin_memcpy(&q, y + n - 8, 8);
        } else if (n >= 4) {
            uint32_t p0, p1, q0, q1;
            __builtin_memcpy(&p0, x, 4);
            __builtin_memcpy(&p1, x + n - 4, 4);
            __builtin_memcpy(&q0, y, 4);
            __builtin_memcpy(&q1, y + n - 4, 4);
            p = p0 | (uint64_t)p1 << 32;
            q = q0 | (uint64_t)q1 << 32;
        } else if (n) {
            p = x[0] | (uint64_t)x[n >> 1] << 8 | (uint64_t)x[n - 1] << 16;
            q = y[0] | (uint64_t)y[n >> 1] << 8 | (uint64_t)y[n - 1] << 16;
        }
        return wrk_order(p, q);
    }
    size_t i = 0;
    while (n - i >= 64) {
        __m128i p = _mm_cmpeq_epi8(wrk_get16(x + i), wrk_get16(y + i));
        __m128i q = _mm_cmpeq_epi8(wrk_get16(x + i + 16), wrk_get16(y + i + 16));
        __m128i r = _mm_cmpeq_epi8(wrk_get16(x + i + 32), wrk_get16(y + i + 32));
        __m128i t = _mm_cmpeq_epi8(wrk_get16(x + i + 48), wrk_get16(y + i + 48));
        if (_mm_movemask_epi8(_mm_and_si128(_mm_and_si128(p, q), _mm_and_si128(r, t))) != 0xFFFF) break;
        i += 64;
    }
    for (; i < n; i += 16) {
        if (i > n - 16) i = n - 16;
        unsigned differ = wrk_equal16(wrk_get16(x + i), wrk_get16(y + i)) ^ 0xFFFF;
        if (differ) {
            i += (size_t)__builtin_ctz(differ);
            return x[i] - y[i];
        }
    }
    return 0;
}
int bcmp(const void *a, const void *b, size_t n) __attribute__((alias("memcmp")));

/* These two read whole blocks of 16 bytes at multiples of 16. Such a block never reaches into another page, so it
 * can be read when one of its bytes can. */
void *memchr(const void *p, int c, size_t n) {
    const char *s = (const char *)p, *end = s + n, *at = (const char *)((uintptr_t)s & ~(uintptr_t)15);
    __m128i x = _mm_set1_epi8((char)c);
    if (!n) return NULL;
    unsigned hits = wrk_equal16(_mm_load_si128((const __m128i *)(const void *)at), x) & (0xFFFFu << (s - at));
    while (!hits) {
        at += 16;
        while (end - at >= 64) {
            const __m128i *v = (const __m128i *)(const void *)at;
            __m128i a = _mm_cmpeq_epi8(_mm_load_si128(v), x), b = _mm_cmpeq_epi8(_mm_load_si128(v + 1), x);
            __m128i d = _mm_cmpeq_epi8(_mm_load_si128(v + 2), x), e = _mm_cmpeq_epi8(_mm_load_si128(v + 3), x);
            if (_mm_movemask_epi8(_mm_or_si128(_mm_or_si128(a, b), _mm_or_si128(d, e)))) break;
            at += 64;
        }
        if (at >= end) return NULL;
        hits = wrk_equal16(_mm_load_si128((const __m128i *)(const void *)at), x);
    }
    at += __builtin_ctz(hits);
    return at < end ? (void *)(uintptr_t)at : NULL;
}
size_t strlen(const char *s) {
    const char *at = (const char *)((uintptr_t)s & ~(uintptr_t)15);
    __m128i zero = _mm_setzero_si128();
    unsigned hits = wrk_equal16(_mm_load_si128((const __m128i *)(const void *)at), zero) & (0xFFFFu << (s - at));
    while (!hits) {
        at += 16;
        hits = wrk_equal16(_mm_load_si128((const __m128i *)(const void *)at), zero);
        WRK_LOOP;
    }
    return (size_t)(at + __builtin_ctz(hits) - s);
}
int strcmp(const char *a, const char *b) {
    while (*a && *a == *b) a++, b++;
    return (unsigned char)*a - (unsigned char)*b;
}
char *strchr(const char *s, int c) {
    for (; *s != (char)c; s++)
        if (!*s) return NULL;
    return (char *)(uintptr_t)s;
}

/* %d, %ld, %lld with an optional width of the form 09, and %s */
int snprintf(char *out, size_t size, const char *form, ...) {
    va_list args;
    size_t n = 0;
    va_start(args, form);
#define WRK_ADD(c) do { if (++n < size) out[n - 1] = (c); } while (0)
    for (; *form; form++) {
        if (*form != '%') {
            WRK_ADD(*form);
            continue;
        }
        int width = 0, longs = 0;
        for (form++; *form >= '0' && *form <= '9'; form++) width = width * 10 + *form - '0';
        for (; *form == 'l'; form++) longs++;
        if (*form == 's') {
            for (const char *s = va_arg(args, const char *); *s; s++) WRK_ADD(*s);
            continue;
        }
        long long x = longs ? va_arg(args, long long) : va_arg(args, int);
        unsigned long long u = x < 0 ? 0 - (unsigned long long)x : (unsigned long long)x;
        char digits[24];
        int k = 0;
        do digits[k++] = (char)('0' + u % 10);
        while (u /= 10);
        if (x < 0) WRK_ADD('-');
        for (int i = k + (x < 0); i < width; i++) WRK_ADD('0');
        while (k) WRK_ADD(digits[--k]);
    }
#undef WRK_ADD
    va_end(args);
    if (size) out[n < size ? n : size - 1] = 0;
    return (int)n;
}

/* Merge sort; only for pointers. */
void qsort(void *data, size_t n, size_t size, int (*compare)(const void *, const void *)) {
    void **from = (void **)data, **to = (void **)malloc(n * size);
    if (!to) { /* slow, but it needs no memory */
        for (size_t i = 1; i < n; i++)
            for (size_t j = i; j && compare(&from[j - 1], &from[j]) > 0; j--) {
                void *x = from[j];
                from[j] = from[j - 1];
                from[j - 1] = x;
            }
        return;
    }
    for (size_t run = 1; run < n; run *= 2) {
        for (size_t at = 0; at < n; at += 2 * run) {
            size_t i = at, m = n - at > run ? at + run : n, j = m, end = n - m > run ? m + run : n;
            for (size_t k = at; k < end; k++) {
                bool first = j == end || (i < m && compare(&from[i], &from[j]) <= 0);
                to[k] = first ? from[i++] : from[j++];
            }
        }
        void **x = from;
        from = to;
        to = x;
    }
    if (from != (void **)data) {
        memcpy(data, from, n * size);
        to = from;
    }
    free(to);
}

/* ---------------------------------------------------------------- memory */

/* The allocator for blocks of more than about 1000 bytes; wear_rt.c manages the smaller ones itself.
 *
 * A region is a mapping full of blocks, one after another. Before each block are its size and the size of its neighbour
 * in front, so neighbours that are free become one block. Free blocks are in lists by size. A big block gets a
 * region of its own; while it is alone there, it grows by moving the mapping and not the bytes. Regions that became
 * empty are kept for the next big block, up to a limit, because new memory costs a page fault every 4 KiB. */
typedef struct wrk_block {
    size_t before; /* bytes of the block in front, 0: this is the first one */
    size_t size;   /* bytes of this one with these two fields, a multiple of 16; 0: end of the region. Bit 0: free */
    struct wrk_block *next, *prev; /* in free blocks only */
} wrk_block;

enum { WRK_HEAD = offsetof(wrk_block, next), WRK_PAGE = 4096, WRK_OWN_MIN = 1 << 18, WRK_BINS = 64 };
#define WRK_IDLE_MOST ((size_t)64 << 20)

static wrk_block *wrk_bins[WRK_BINS];
static uint64_t wrk_bins_used;
static size_t wrk_idle; /* bytes in empty regions */
/* The first region; a small program needs no other one. */
static _Alignas(16) char wrk_first[1 << 20];
#define WRK_FIRST ((wrk_block *)(void *)wrk_first)

WRK_INLINE wrk_block *wrk_block_at(const void *b, size_t offset) {
    return (wrk_block *)(void *)((char *)(uintptr_t)b + offset);
}
/* Is there nothing else in its region? */
WRK_INLINE bool wrk_alone(const wrk_block *b, size_t size) { return !b->before && !wrk_block_at(b, size)->size; }

/* Four lists for each doubling of the size, from 1 KiB on. */
WRK_INLINE unsigned wrk_bin(size_t size) {
    if (size < 1024) return 0;
    unsigned level = 63 - (unsigned)__builtin_clzl(size), n = (level - 10) * 4 + (unsigned)(size >> (level - 2) & 3);
    return n < WRK_BINS ? n : WRK_BINS - 1;
}
/* Makes a free block of `size` bytes and puts it into its list. */
static void wrk_block_add(wrk_block *b, size_t size) {
    unsigned n = wrk_bin(size);
    b->size = size | 1;
    wrk_block_at(b, size)->before = size;
    b->prev = NULL;
    b->next = wrk_bins[n];
    if (b->next) b->next->prev = b;
    wrk_bins[n] = b;
    wrk_bins_used |= 1ull << n;
}
/* Takes a free block out of its list and returns its size. */
static size_t wrk_block_take(wrk_block *b) {
    size_t size = b->size &= ~(size_t)1;
    unsigned n = wrk_bin(size);
    if (b->next) b->next->prev = b->prev;
    if (b->prev) b->prev->next = b->next;
    else if (!(wrk_bins[n] = b->next)) wrk_bins_used &= ~(1ull << n);
    return size;
}

static void *wrk_map(size_t size) {
    return mmap(NULL, size, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
}
WRK_INLINE size_t wrk_pages(size_t size) { return (size + WRK_PAGE - 1) & ~(size_t)(WRK_PAGE - 1); }

/* A new region with a free block of at least `need` bytes. */
static wrk_block *wrk_region(size_t need) {
    static size_t last; /* size of the last region with several blocks */
    wrk_block *b = WRK_FIRST;
    size_t size = sizeof wrk_first;
    if (last || need > size - WRK_HEAD) {
        if (need < WRK_OWN_MIN) last = size = last < (size_t)32 << 20 ? 2 * last : last;
        else size = wrk_pages(need + WRK_HEAD);
        b = (wrk_block *)wrk_map(size);
        if (b == MAP_FAILED) return NULL;
    } else {
        last = size;
    }
    b->before = 0;
    wrk_block_at(b, size - WRK_HEAD)->size = 0;
    wrk_block_add(b, size - WRK_HEAD);
    wrk_idle += size;
    return b;
}

/* Cuts a block that is in no list to `need` bytes, if the rest is worth it. A big block keeps the rest of its last
 * page: it must stay alone in its region to grow without being copied. */
static void wrk_block_cut(wrk_block *b, size_t need) {
    size_t rest = b->size - need;
    if (rest < (need < WRK_OWN_MIN ? 64 : WRK_PAGE)) return;
    b->size = need;
    b = wrk_block_at(b, need);
    b->before = need;
    wrk_block *next = wrk_block_at(b, rest);
    if (next->size & 1) rest += wrk_block_take(next);
    wrk_block_add(b, rest);
}

WRK_INLINE size_t wrk_need(size_t size) { return size < 48 ? 64 : (size + WRK_HEAD + 15) & ~(size_t)15; }

static void *wrk_heap_alloc(size_t size) {
    if (size > PTRDIFF_MAX - 2 * WRK_PAGE) {
        errno = ENOMEM;
        return NULL;
    }
    size_t need = wrk_need(size);
    unsigned n = wrk_bin(need);
    wrk_block *b = wrk_bins[n];
    /* Blocks in this list can be too small, all those in the next ones are big enough. */
    for (int tries = 32; b && b->size < need; b = b->next)
        if (!--tries) {
            b = NULL;
            break;
        }
    if (!b) {
        uint64_t more = n + 1 < WRK_BINS ? wrk_bins_used >> (n + 1) : 0;
        b = more ? wrk_bins[n + 1 + (unsigned)__builtin_ctzl(more)] : wrk_region(need);
        if (!b) return NULL;
    }
    size_t have = wrk_block_take(b);
    if (wrk_alone(b, have)) wrk_idle -= have + WRK_HEAD;
    wrk_block_cut(b, need);
    return (char *)b + WRK_HEAD;
}

void free(void *p) {
    if (!p) return;
    wrk_block *b = wrk_block_at(p, -(size_t)WRK_HEAD), *next = wrk_block_at(b, b->size);
    size_t size = b->size;
    if (next->size & 1) size += wrk_block_take(next);
    if (b->before) {
        wrk_block *front = wrk_block_at(b, -b->before);
        if (front->size & 1) {
            size += wrk_block_take(front);
            b = front;
        }
    }
    b->size = size;
    if (wrk_alone(b, size)) {
        size_t region = size + WRK_HEAD;
        if (b != WRK_FIRST && wrk_idle + region > WRK_IDLE_MOST) {
            munmap(b, region);
            return;
        }
        wrk_idle += region;
    }
    wrk_block_add(b, size);
}

void *realloc(void *p, size_t size) {
    if (!p) return wrk_heap_alloc(size);
    wrk_block *b = wrk_block_at(p, -(size_t)WRK_HEAD), *next = wrk_block_at(b, b->size);
    size_t have = b->size, need = wrk_need(size);
    if (size > PTRDIFF_MAX - 2 * WRK_PAGE) {
        errno = ENOMEM;
        return NULL;
    }
    if (need <= have) {
        wrk_block_cut(b, need);
        return p;
    }
    if (b != WRK_FIRST && wrk_alone(b, have)) {
        size_t region = wrk_pages(need + WRK_HEAD);
        void *to = mremap(b, have + WRK_HEAD, region, MREMAP_MAYMOVE);
        if (to == MAP_FAILED) return NULL;
        b = (wrk_block *)to;
        b->size = region - WRK_HEAD;
        next = wrk_block_at(b, b->size);
        next->before = b->size;
        next->size = 0;
        return (char *)b + WRK_HEAD;
    }
    if ((next->size & 1) && have + next->size > need) {
        b->size = have + wrk_block_take(next);
        wrk_block_at(b, b->size)->before = b->size;
        wrk_block_cut(b, need);
        return p;
    }
    void *q = wrk_heap_alloc(size);
    if (!q) return NULL;
    memcpy(q, p, have - WRK_HEAD);
    free(p);
    return q;
}

void *malloc(size_t size) { return wrk_heap_alloc(size); }
void *calloc(size_t count, size_t size) {
    size_t n;
    if (__builtin_mul_overflow(count, size, &n)) n = SIZE_MAX;
    void *p = wrk_heap_alloc(n);
    return p ? memset(p, 0, n) : NULL;
}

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
static void (*wrk_at_exit[8])(void);
static int wrk_at_exit_count;
int atexit(void (*f)(void)) {
    if (wrk_at_exit_count == 8) return -1;
    wrk_at_exit[wrk_at_exit_count++] = f;
    return 0;
}
void exit(int code) {
    while (wrk_at_exit_count) wrk_at_exit[--wrk_at_exit_count]();
    _exit(code);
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
