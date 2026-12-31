/* WeaR runtime for native and wasm: core types and leaf functions.
 *
 * The C backend emits ONE translation unit: this header, wear_obj.h (containers, objects), the
 * generated program, and wear_rt.c. Everything is `static`, so the C compiler can inline across the
 * runtime and drop what is unused.
 *
 * Conventions
 *   - `const wr_str *` parameters are borrowed. Returned `wr_str *` are owned by the caller (rc + 1).
 *   - Functions never return NULL unless the comment says so.
 *   - `wr_loc loc` is the position reported by a panic.
 *   - The code must be free of undefined behaviour, including strict aliasing (it is compiled with
 *     strict aliasing on), and must not need libc when WR_WASM is defined.
 *
 * Configuration macros (set on the command line or before the include):
 *   WR_WASM         freestanding wasm32, host functions are imported from module "env"
 *   WR_DEBUG        overflow checks, leak report at exit
 *   WR_LIBC_MALLOC  every allocation goes to malloc/free (for ASan and valgrind)
 */
#ifndef WEAR_RT_H
#define WEAR_RT_H

/* Must come before the first system header, also when compiling with -std=c11. */
#if !defined(WR_WASM)
#ifndef _GNU_SOURCE
#define _GNU_SOURCE 1
#endif
#ifndef _DARWIN_C_SOURCE
#define _DARWIN_C_SOURCE 1
#endif
#ifndef _CRT_SECURE_NO_WARNINGS
#define _CRT_SECURE_NO_WARNINGS 1
#endif
#endif

#include <stdint.h>
#include <stddef.h>
#include <stdbool.h>

#if defined(WR_WASM)
#undef WR_LIBC_MALLOC /* there is none */
#endif

/* A program uses only a part of the runtime. */
#pragma GCC diagnostic ignored "-Wunused-function"
#pragma GCC diagnostic ignored "-Wunused-const-variable"

#if defined(WR_WASM)
/* No libc: defined in wear_rt.c (clang also emits calls to them on its own). */
void *memcpy(void *restrict dst, const void *restrict src, size_t n);
void *memmove(void *dst, const void *src, size_t n);
void *memset(void *dst, int c, size_t n);
int memcmp(const void *a, const void *b, size_t n);
size_t strlen(const char *s);
#else
#include <string.h>
#endif

#define WR_LIKELY(x) __builtin_expect(!!(x), 1)
#define WR_UNLIKELY(x) __builtin_expect(!!(x), 0)
#define WR_NOINLINE __attribute__((noinline, cold))
#define WR_INLINE static inline __attribute__((always_inline))

/* Lengths have a type that differs from every element type, so that type-based alias analysis can
 * prove that writing list elements does not change a list's length. */
#if defined(_WIN64)
typedef intptr_t wr_len; /* same type as int64_t there: correct, only less optimizable */
#elif defined(WR_WASM) || defined(__APPLE__)
typedef long wr_len; /* int64_t is `long long` there */
#else
typedef long long wr_len; /* int64_t is `long` on LP64 systems */
#endif

/* ------------------------------------------------------------------ panics */

/* Source position packed as (file index << 20 | line); 0 = unknown. The program defines wr_files[]. */
typedef uint32_t wr_loc;
#define WR_LOC(file, line) ((wr_loc)(((uint32_t)(file) << 20) | ((uint32_t)(line) & 0xFFFFF)))
extern const char *const wr_files[];

/* Prints "panic: msg" and "  at path:line", flushes stdout first, exits with 101. */
_Noreturn static void wr_panic(const char *msg, wr_loc loc);
/* Where the program last called a library function that can fail: shown for panics inside the library. */
static wr_loc wr_site;
static struct { const void *error; wr_loc at; } wr_raised;
WR_INLINE void wr_site_set(int64_t at) { wr_site = (wr_loc)at; }
WR_INLINE void wr_site_raise(const void *error, int64_t at) {
    if (at < 0 && wr_raised.error == error) return;
    wr_loc own = (wr_loc)(at < 0 ? -at : at);
    wr_raised.error = error;
    wr_raised.at = own ? own : wr_site;
}
WR_INLINE int64_t wr_site_at(const void *error) { return wr_raised.error == error ? (int64_t)wr_raised.at : 0; }
struct wr_str;
static struct wr_str *wr_site_of(const void *error);
_Noreturn static void wr_panic_index(int64_t index, int64_t len, wr_loc loc);

/* -------------------------------------------------------- reference counts */

/* Every heap object starts with `uint32_t rc`. Counts with the top bit set are immortal. */
#define WR_IMMORTAL 0x80000000u
#define WR_RETAIN_RC(rc) do { if (WR_LIKELY(!((rc) & WR_IMMORTAL))) (rc)++; } while (0)

/* Allocation. wr_alloc never fails (panics "out of memory") and does not clear. The size passed to
 * wr_free/wr_realloc must be the size that was allocated. wr_free(NULL, n) does nothing and
 * wr_realloc(NULL, 0, n) allocates. Blocks are aligned to 8 bytes.
 *
 * Small sizes come from one free list per size class; when the size is a constant the whole
 * operation is a few instructions in the caller. */
#define WR_SMALL_MAX 1024
#define WR_CLASS_COUNT 40

/* Free blocks are read and written through a type that may alias every object, because the compiler
 * must not move accesses to the old or new object across them. */
typedef struct wr_free_node { struct wr_free_node *next; } __attribute__((may_alias)) wr_free_node;

#if !defined(WR_LIBC_MALLOC)
static wr_free_node *wr_free_lists[WR_CLASS_COUNT];
#endif
#if defined(WR_DEBUG)
static int64_t wr_live_objects; /* allocations that were not freed yet */
#define WR_COUNT_LIVE(n) (wr_live_objects += (n))
#else
#define WR_COUNT_LIVE(n) ((void)0)
#endif

static void *wr_alloc_any(size_t size);
static void wr_free_any(void *p, size_t size);
static void *wr_alloc_refill(unsigned cls);
static void *wr_realloc(void *p, size_t old_size, size_t new_size);

/* Classes: steps of 8 bytes up to 128, of 16 up to 256, of 32 up to 512, of 64 up to 1024. */
WR_INLINE unsigned wr_size_class(size_t size) {
    unsigned n = (unsigned)((size + 7) >> 3);
    return n <= 16 ? n - (n != 0) : n <= 32 ? 16 + ((n - 17) >> 1) : n <= 64 ? 24 + ((n - 33) >> 2)
                                                                             : 32 + ((n - 65) >> 3);
}

WR_INLINE void *wr_alloc(size_t size) {
#if !defined(WR_LIBC_MALLOC)
    if (__builtin_constant_p(size) && size <= WR_SMALL_MAX) {
        unsigned cls = wr_size_class(size);
        wr_free_node *p = wr_free_lists[cls];
        WR_COUNT_LIVE(1);
        if (WR_UNLIKELY(!p)) return wr_alloc_refill(cls);
        wr_free_lists[cls] = p->next;
        return p;
    }
#endif
    return wr_alloc_any(size);
}

/* Libraries export another `wr_free` (see host.rs); the two must not have the same symbol. */
#define wr_free wr_free_block
WR_INLINE void wr_free(void *p, size_t size) {
#if !defined(WR_LIBC_MALLOC)
    if (__builtin_constant_p(size) && size <= WR_SMALL_MAX) {
        if (WR_UNLIKELY(!p)) return;
        unsigned cls = wr_size_class(size);
        wr_free_node *n = (wr_free_node *)p;
        WR_COUNT_LIVE(-1);
        n->next = wr_free_lists[cls];
        wr_free_lists[cls] = n;
        return;
    }
#endif
    wr_free_any(p, size);
}

/* ----------------------------------------------------------------- strings */

typedef struct wr_str {
    uint32_t rc;
    uint32_t hash;  /* cached, 0 = not computed yet */
    wr_len len;     /* bytes */
    wr_len cps;     /* code points; len == cps means ASCII, then positions are offsets */
    wr_len cap;     /* bytes allocated for data without the NUL */
    char data[];    /* always NUL-terminated */
} wr_str;

/* Static string literal: WR_LIT(name, bytes, code_points, "text") defines `wr_str *const name`. */
#define WR_LIT(name, nbytes, ncps, text) \
    static struct { uint32_t rc, hash; wr_len len, cps, cap; char data[(nbytes) + 1]; } name##_s = \
        { WR_IMMORTAL, 0, (nbytes), (ncps), (nbytes), text }; \
    static wr_str *const name = (wr_str *)&name##_s

static wr_str *const wr_empty; /* "" (tentative definition, defined in wear_rt.c) */

WR_INLINE wr_str *wr_str_retain(wr_str *s) { WR_RETAIN_RC(s->rc); return s; }
static void wr_str_free(wr_str *s);
WR_INLINE void wr_str_release(wr_str *s) {
    if (s && !(s->rc & WR_IMMORTAL) && --s->rc == 0) wr_str_free(s);
}

static wr_str *wr_str_new(const char *bytes, wr_len len);          /* copies valid UTF-8 */
static wr_str *wr_str_from_cstr(const char *s);                    /* invalid UTF-8 becomes U+FFFD, NULL "" */
static wr_str *wr_str_from_bytes(const char *bytes, wr_len len);   /* same, with a length */
static wr_str *wr_str_concat2(const wr_str *a, const wr_str *b);
static wr_str *wr_str_concat_n(int n, const wr_str *const *parts);
/* *place += s. Steals *place and stores the result. Appends in place when rc == 1 (growing the
 * buffer geometrically). `s` may be *place itself. */
static wr_str *wr_str_appended(wr_str *t, const wr_str *s); /* takes t */
WR_INLINE void wr_str_append(wr_str **place, const wr_str *s) { *place = wr_str_appended(*place, s); }
static bool wr_str_eq(const wr_str *a, const wr_str *b);
static int64_t wr_str_cmp(const wr_str *a, const wr_str *b);
static uint32_t wr_str_hash(const wr_str *s);                      /* never 0 */
/* One-character ASCII strings are shared immortal objects; no allocation. */
static wr_str *wr_str_index(const wr_str *s, int64_t i, wr_loc loc);
static wr_str *wr_str_slice(const wr_str *s, int64_t lo, int64_t hi);
static int64_t wr_str_find(const wr_str *s, const wr_str *needle, int64_t start);
static int64_t wr_str_rfind(const wr_str *s, const wr_str *needle);
static wr_str *wr_str_replace(const wr_str *s, const wr_str *from, const wr_str *to);
static wr_str *wr_str_upper(const wr_str *s);
static wr_str *wr_str_lower(const wr_str *s);
static wr_str *wr_str_strip(const wr_str *s, const wr_str *chars, int64_t mode);
static bool wr_str_starts_with(const wr_str *s, const wr_str *p);
static bool wr_str_ends_with(const wr_str *s, const wr_str *p);
static wr_str *wr_str_repeat(const wr_str *s, int64_t n);
static int64_t wr_str_ord(const wr_str *s, wr_loc loc);
static wr_str *wr_str_chr(int64_t cp, wr_loc loc);
WR_INLINE int64_t wr_str_off_end(const wr_str *s) { return s->len; }
static int64_t wr_str_off_next(const wr_str *s, int64_t off);
static wr_str *wr_str_off_char(const wr_str *s, int64_t off);
/* The character at an offset whose first byte is `b`. A loop over the characters of a text keeps `b` in a register:
 * most characters are ASCII, and then nothing else is read. */
static wr_str *wr_str_char_at(const wr_str *s, int64_t off, unsigned char b);
#define WR_CHAR_AT(s, off) ((unsigned char)(s)->data[off])
#define WR_CHAR_STEP(b, s, off) (WR_LIKELY((b) < 128) ? (off) + 1 : wr_str_off_next(s, off))
#define WR_CHAR_ORD(b, c, loc) (WR_LIKELY((b) < 128) ? (int64_t)(b) : wr_str_ord(c, loc))
/* Splitting reports every part to a callback-free cursor so that list construction stays in
 * wear_obj.h: returns the next part (owned) and advances *off, or NULL when done. Start with
 * *off = 0. After the last part *off is set to -1. */
static wr_str *wr_str_split_next(const wr_str *s, const wr_str *sep, int64_t *off);
static wr_str *wr_str_split_ws_next(const wr_str *s, int64_t *off);
static wr_str *wr_str_join(const wr_str *sep, wr_str *const *items, wr_len n);

/* ----------------------------------------------------------------- numbers */

static bool wr_parse_int(const wr_str *s, int64_t *out);
static bool wr_parse_float(const wr_str *s, double *out);          /* correctly rounded */
/* Formatting into a buffer; return the length (no NUL). */
#define WR_INT_BUF 24
#define WR_FLOAT_BUF 40
static int wr_fmt_i64(char *buf, int64_t v);
static int wr_fmt_u64(char *buf, uint64_t v);
static int wr_fmt_f64(char *buf, double v);                        /* Python repr */
static int wr_fmt_f32(char *buf, float v);
static wr_str *wr_i64_to_str(int64_t v);                           /* small ints may be cached */
static wr_str *wr_u64_to_str(uint64_t v);
static wr_str *wr_f64_to_str(double v);
static wr_str *wr_f32_to_str(float v);
static wr_str *wr_f64_to_fixed(double v, int64_t digits);          /* exact, ties to even */
static wr_str *wr_bool_to_str(bool v);                             /* immortal */
static int64_t wr_hash_i64(int64_t v);                             /* 0 <= h < 2^53, well mixed */
static int64_t wr_hash_f64(double v);                              /* equal floats hash equal: 0.0 and -0.0 */
static int64_t wr_hash_combine(int64_t a, int64_t b);

/* Math. Native: libm. Wasm: sqrt/floor/ceil/trunc/fabs are instructions, others are imported. */
static double wr_sin(double x);   static double wr_cos(double x);   static double wr_tan(double x);
static double wr_asin(double x);  static double wr_acos(double x);  static double wr_atan(double x);
static double wr_sinh(double x);  static double wr_cosh(double x);  static double wr_tanh(double x);
static double wr_exp(double x);   static double wr_log(double x);   static double wr_log2(double x);
static double wr_log10(double x); static double wr_atan2(double y, double x);
static double wr_pow(double x, double y);
static double wr_fmod(double x, double y);                         /* C fmod */
static double wr_round_even(double x);
WR_INLINE double wr_sqrt(double x) { return __builtin_sqrt(x); }
WR_INLINE double wr_floor(double x) { return __builtin_floor(x); }
WR_INLINE double wr_ceil(double x) { return __builtin_ceil(x); }
WR_INLINE double wr_trunc(double x) { return __builtin_trunc(x); }
WR_INLINE double wr_fabs(double x) { return __builtin_fabs(x); }

/* ------------------------------------------------------------------ system */

/* Buffered output. fd 1 or 2. stdout is flushed at exit, before reading stdin, before panics and
 * stderr output, and at every line end when it is a terminal. stderr is unbuffered. */
static void wr_write(int fd, const char *bytes, wr_len len);
static void wr_flush(void);
WR_INLINE void wr_write_str(int fd, const wr_str *s) { wr_write(fd, s->data, s->len); }
static void wr_write_i64(int fd, int64_t v);
static void wr_write_u64(int fd, uint64_t v);
static void wr_write_f64(int fd, double v);
static void wr_write_f32(int fd, float v);

static double wr_time_now(void);
static double wr_time_mono(void);
static void wr_sleep(double seconds);
static wr_str *wr_read_line(bool keep);                            /* NULL at end of input; keep: with its \n */
static wr_str *wr_read_file(const wr_str *path);                   /* NULL on failure */
static bool wr_write_file(const wr_str *path, const wr_str *text, int64_t how);
/* The bytes as they are, in a string that nobody else may see: release it with wr_str_free. */
static wr_str *wr_load_file(const wr_str *path);
/* how: 0 = new contents, 1 = append, 2 = the file must be new */
static bool wr_store_file(const wr_str *path, const char *data, wr_len len, int64_t how);
static int64_t wr_file_error(void);                                /* why the last of these calls failed */
static bool wr_file_exists(const wr_str *path);
static bool wr_remove_file(const wr_str *path);
static bool wr_make_dir(const wr_str *path);                       /* true if it exists afterwards */
/* Sorted names as one string, separated by NUL characters because a file name may contain any
 * other one. wear_obj.h turns it into a list with wr_names_next, which returns the next name
 * (owned) or NULL when done; start with *off = 0. The listing itself is NULL on failure. */
static wr_str *wr_list_dir_joined(const wr_str *path);
static wr_str *wr_names_next(const wr_str *joined, int64_t *off);
static int64_t wr_arg_count(void);                                 /* without the program name */
static wr_str *wr_arg_at(int64_t i);                               /* 0 <= i < wr_arg_count() */
static wr_str *wr_env(const wr_str *name);                         /* NULL when unset */
static int64_t wr_entropy(void);                                   /* 32 random bits, -1: the system has none */
_Noreturn static void wr_exit(int64_t code);

/* Called by the generated entry point. wr_rt_finish flushes and, with WR_DEBUG, reports leaks:
 * "leak: N objects still alive (reference cycle? use `weak`)" on stderr. */
static void wr_rt_init(int argc, char **argv);
static void wr_rt_finish(void);

#endif /* WEAR_RT_H */
