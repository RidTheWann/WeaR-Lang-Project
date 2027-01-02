/* The functions of libc that do not depend on the system: bytes and texts, sorting, the allocator, the end.
 *
 * kilat_sys.h (Linux) and kilat_win.h (Windows) include this file, after the headers with the prototypes and after
 * these few functions and macros, which are all that the allocator needs of the system:
 *
 *   wrk_map, wrk_unmap   take whole pages from the system and give them back; NULL: there is no memory left
 *   wrk_grow             makes such a region bigger, at the same place or elsewhere, and keeps what it holds
 *   WRK_LOCK, WRK_UNLOCK around everything that changes the heap
 *   WRK_LONG             the type that `l` in a format stands for
 */
#ifndef WEAR_KILAT_LIBC_H
#define WEAR_KILAT_LIBC_H

/* Macros in the headers of glibc from version 2.43 on, which keep the `const` of the argument */
#undef memchr
#undef strchr

#define WRK_INLINE static inline __attribute__((always_inline))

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

/* What %.7f shows of a number from 0 to 1: how many times 1/10000000, to the nearest one and, in the middle, to the
 * even one. That is exact: only bits that are far too small to count get lost. */
static uint64_t wrk_decimals(double x) {
    unsigned __int128 all = (unsigned __int128)(uint64_t)(x * 18446744073709551616.0) * 10000000;
    uint64_t n = (uint64_t)(all >> 64), rest = (uint64_t)all, half = 1ull << 63;
    return n + (rest > half || (rest == half && n & 1));
}

/* %d, %ld, %lld and the same with `u`, with an optional width of the form 09; %.7f for the times of files; %s */
int vsnprintf(char *out, size_t size, const char *form, va_list args) {
    size_t n = 0;
#define WRK_ADD(c) do { if (++n < size) out[n - 1] = (c); } while (0)
    for (; *form; form++) {
        if (*form != '%') {
            WRK_ADD(*form);
            continue;
        }
        int width = 0, longs = 0, k = 0;
        for (form++; *form >= '0' && *form <= '9'; form++) width = width * 10 + *form - '0';
        for (; *form == 'l'; form++) longs++;
        if (*form == 's') {
            for (const char *s = va_arg(args, const char *); *s; s++) WRK_ADD(*s);
            continue;
        }
        char digits[32]; /* the last one comes first */
        unsigned long long u;
        bool minus = false;
        if (*form == '.') {
            double x = va_arg(args, double);
            form += 2;
            minus = __builtin_signbit(x);
            if (minus) x = -x;
            u = (unsigned long long)x;
            uint64_t part = wrk_decimals(x - (double)u);
            if (part == 10000000) u++;
            for (; k < 7; part /= 10) digits[k++] = (char)('0' + part % 10);
            digits[k++] = '.';
        } else if (*form == 'u') {
            u = longs > 1 ? va_arg(args, unsigned long long)
                : longs ? va_arg(args, unsigned WRK_LONG) : va_arg(args, unsigned);
        } else {
            long long x = longs > 1 ? va_arg(args, long long) : longs ? va_arg(args, WRK_LONG) : va_arg(args, int);
            minus = x < 0;
            u = minus ? 0 - (unsigned long long)x : (unsigned long long)x;
        }
        do digits[k++] = (char)('0' + u % 10);
        while (u /= 10);
        if (minus) WRK_ADD('-');
        for (int i = k + minus; i < width; i++) WRK_ADD('0');
        while (k) WRK_ADD(digits[--k]);
    }
#undef WRK_ADD
    if (size) out[n < size ? n : size - 1] = 0;
    return (int)n;
}
int snprintf(char *out, size_t size, const char *form, ...) {
    va_list args;
    va_start(args, form);
    int n = vsnprintf(out, size, form, args);
    va_end(args);
    return n;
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

/* --------------------------------------------------------------- numbers */

/* Compilers use the instruction themselves, but call a function in code that they want to be small. */
double floor(double x) {
    __asm__("roundsd $9, %0, %0" : "+x"(x));
    return x;
}
double ceil(double x) {
    __asm__("roundsd $10, %0, %0" : "+x"(x));
    return x;
}
double trunc(double x) {
    __asm__("roundsd $11, %0, %0" : "+x"(x));
    return x;
}

/* ---------------------------------------------------------------- memory */

/* The allocator for blocks of more than about 1000 bytes; wear_rt.c manages the smaller ones itself.
 *
 * A region is a mapping full of blocks, one after another. Before each block are its size and the size of its neighbour
 * in front, so neighbours that are free become one block. Free blocks are in lists by size. A big block gets a
 * region of its own; while it is alone there, the system makes the region bigger, mostly without copying the bytes.
 * Regions that became empty are kept for the next big block, up to a limit, because new memory costs a page fault
 * every 4 KiB. */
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
        if (!b) return NULL;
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

static void wrk_heap_free(void *p) {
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
            wrk_unmap(b, region);
            return;
        }
        wrk_idle += region;
    }
    wrk_block_add(b, size);
}

static void *wrk_heap_move(void *p, size_t size) {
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
        b = (wrk_block *)wrk_grow(b, have + WRK_HEAD, region);
        if (!b) return NULL;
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
    wrk_heap_free(p);
    return q;
}

void free(void *p) {
    if (!p) return;
    WRK_LOCK;
    wrk_heap_free(p);
    WRK_UNLOCK;
}
void *realloc(void *p, size_t size) {
    WRK_LOCK;
    void *q = p ? wrk_heap_move(p, size) : wrk_heap_alloc(size);
    WRK_UNLOCK;
    return q;
}
void *malloc(size_t size) {
    WRK_LOCK;
    void *p = wrk_heap_alloc(size);
    WRK_UNLOCK;
    return p;
}
void *calloc(size_t count, size_t size) {
    size_t n;
    if (__builtin_mul_overflow(count, size, &n)) n = SIZE_MAX;
    void *p = malloc(n);
    return p ? memset(p, 0, n) : NULL;
}

/* --------------------------------------------------------------- the end */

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

#endif /* WEAR_KILAT_LIBC_H */
