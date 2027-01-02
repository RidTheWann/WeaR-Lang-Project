/* The compiled runtime of programs that the built-in code generator makes: implementation of kilat.h, the entry
 * point, and the native code of the standard modules. One translation unit, so that the C compiler can inline
 * everywhere and drop what nobody needs.
 *
 * crates/wear-backend-native/build.rs compiles it in two variants for each system and puts them into the compiler:
 *
 *   full       linked with libc and libm, for programs that use them
 *   WRK_CORE   without any library, on top of system calls (kilat_sys.h). It has everything but mathematical functions
 *              and some native code of the library. Nothing is loaded or initialised before such a program runs, so it
 *              starts several times faster than a C program.
 *   WRK_WINDOWS                     what WRK_CORE has, for Windows, on top of kernel32.dll (kilat_win.h)
 *   WRK_WINDOWS, WRK_WINDOWS_FULL   everything, for Windows
 *
 * and, when a test asks for it, one more with WRK_CHECKED, see the end of kilat.h and kilat_check.h.
 *
 * The containers are those of wear_obj.h with the element type as data instead of as a macro parameter. The names of
 * the macros are given at each function; a change in one of the two places belongs into the other, too, and
 * tests/test_kilat.c compares them.
 */

/* Only what needs no library: no mathematical functions, no local time, no `http` and `game` */
#if defined(WRK_CORE) || (defined(WRK_WINDOWS) && !defined(WRK_WINDOWS_FULL))
#define WRK_SMALL 1
#endif

#if !defined(WRK_CORE) && !defined(WRK_WINDOWS)
/* The headers of glibc 2.38 replace strtol and sscanf by new versions for C23. Without them a compiler that was built
 * with a new glibc makes programs that run with older ones, too. */
#define _GNU_SOURCE 1
#include <features.h>
#undef __GLIBC_USE_C2X_STRTOL
#define __GLIBC_USE_C2X_STRTOL 0
#undef __GLIBC_USE_C23_STRTOL
#define __GLIBC_USE_C23_STRTOL 0
#endif

#include "wear_rt.h"
#include "wear_obj.h"
#include "kilat.h"

/* Where the linker of Kilat puts the program. Tests have one of their own. */
#if !defined(wrk_program)
#define wrk_program ((const wr_program *)WRK_DATA_BASE)
#endif
#define wr_files (wrk_program->files)

/* Memory of the program as it is: what lies there was written by generated code, which knows no C types. */
typedef uint64_t __attribute__((may_alias)) wrk_word;
typedef uint32_t __attribute__((may_alias)) wrk_half;
typedef void *__attribute__((may_alias)) wrk_ref;

/* One more or one less reference to an object that is not immortal; WRK_LESS is true when that was the last one. */
#if defined(WRK_CHECKED)
#include "kilat_check.h"
#define WRK_MORE(rc) wrk_check_retain(rc, WRK_CALLER)
#define WRK_LESS(rc) wrk_check_release(rc, WRK_CALLER)
#else
#define WRK_MORE(rc) ((void)++*(rc))
#define WRK_LESS(rc) (--*(rc) == 0)
#endif

/* ---------------------------------------------------------------- elements */

/* Bytes of `count` elements. */
WR_INLINE size_t wrk_bytes(int64_t count, size_t size) {
    size_t n;
    if (WR_UNLIKELY(__builtin_mul_overflow((uint64_t)count, size, &n) || n > PTRDIFF_MAX)) wr_panic("out of memory", 0);
    return n;
}

/* Copies elements, which are often few: calling memcpy takes longer than copying four words. */
WR_INLINE void wrk_copy(void *restrict to, const void *restrict from, size_t n) {
    char *d = (char *)to;
    const char *s = (const char *)from;
    if (n > 64 || n & 7) {
        memcpy(d, s, n);
        return;
    }
    for (; n; n -= 8, d += 8, s += 8) {
        uint64_t w;
        memcpy(&w, s, 8);
        memcpy(d, &w, 8);
#if defined(__GNUC__)
        __asm__("" : : : "memory"); /* the compiler would make a call to memcpy of this loop */
#endif
    }
}

/* RET for n elements: one more reference to everything in them. */
static void wrk_retain_all(char *p, wr_len n, const wrk_elem *e) {
    const wrk_ref *refs = (const wrk_ref *)(void *)p;
    switch (e->kind) {
    case WRK_PLAIN: return;
    case WRK_REF:
        for (wr_len i = 0; i < n; i++) {
            wrk_half *rc = (wrk_half *)refs[i];
            if (rc) WRK_MORE(rc);
        }
        return;
    case WRK_FIXED:
        for (wr_len i = 0; i < n; i++) {
            wrk_half *rc = (wrk_half *)refs[i];
            if (rc) WR_RETAIN_RC(*rc);
        }
        return;
    default:
        for (; n > 0; n--, p += e->size) e->retain(p);
    }
}

/* REL for n elements. Every release can run code of the program. */
static void wrk_release_all(char *p, wr_len n, const wrk_elem *e) {
    const wrk_ref *refs = (const wrk_ref *)(void *)p;
    switch (e->kind) {
    case WRK_PLAIN: return;
    case WRK_REF:
        for (wr_len i = 0; i < n; i++) {
            wrk_half *rc = (wrk_half *)refs[i];
            if (rc && WRK_LESS(rc)) e->release(rc);
        }
        return;
    case WRK_FIXED:
        for (wr_len i = 0; i < n; i++) {
            wrk_half *rc = (wrk_half *)refs[i];
            if (rc && !(*rc & WR_IMMORTAL) && WRK_LESS(rc)) e->release(rc);
        }
        return;
    default:
        for (; n > 0; n--, p += e->size) e->release(p);
    }
}

/* Exchanges two elements. */
WR_INLINE void wrk_exchange(char *a, char *b, size_t size) {
    for (; size >= 8; size -= 8, a += 8, b += 8) {
        uint64_t x, y;
        memcpy(&x, a, 8);
        memcpy(&y, b, 8);
        memcpy(a, &y, 8);
        memcpy(b, &x, 8);
    }
    for (; size; size--, a++, b++) {
        char x = *a;
        *a = *b;
        *b = x;
    }
}

/* ------------------------------------------------------------------- lists */

static wrk_list *wrk_list_new(int64_t cap, uint32_t size) { /* _new */
    wrk_list *l = (wrk_list *)wr_alloc(sizeof(wrk_list));
    l->rc = 1;
    l->len = 0;
    l->cap = (wr_len)cap;
    l->data = cap > 0 ? (char *)wr_alloc(wrk_bytes(cap, size)) : NULL;
    return l;
}

static void wrk_list_end(void *p);

static WR_HOT_NOINLINE void wrk_list_drop(wrk_list *l, const wrk_elem *e) { /* _drop */
    if (e->kind == WRK_PLAIN) { /* nothing in it needs to be released */
        void *data = l->data;
        size_t bytes = (size_t)l->cap * e->size;
        wr_free(l, sizeof(wrk_list));
        wr_free(data, bytes);
        return;
    }
    if (e->deep) {
        if (WR_UNLIKELY(wr_drop_depth >= WR_DROP_LIMIT)) {
            /* The list is dead: its count and the gap behind it can hold what the elements are. */
            memcpy(l, &e, sizeof e);
            wr_drop_defer(l, wrk_list_end);
            return;
        }
        wr_drop_depth++;
    }
    wrk_release_all(l->data, l->len, e);
    wr_free(l->data, (size_t)l->cap * e->size);
    wr_free(l, sizeof(wrk_list));
    WR_DROP_LEAVE(e->deep)
}

/* Drops a list whose turn has come. */
static void wrk_list_end(void *p) {
    const wrk_elem *e;
    memcpy(&e, p, sizeof e);
    wrk_list_drop((wrk_list *)p, e);
}

static void wrk_list_set_cap(wrk_list *l, int64_t cap, size_t size) { /* _set_cap */
    size_t bytes = wrk_bytes(cap, size);
    l->data = (char *)wr_realloc(l->data, (size_t)l->cap * size, bytes);
    l->cap = (wr_len)cap;
}
static WR_HOT_NOINLINE void wrk_list_grow(wrk_list *l, uint32_t size) { /* _grow */
    wrk_list_set_cap(l, l->cap < 4 ? 4 : (int64_t)l->cap * 2, size);
}
static void wrk_list_reserve(wrk_list *l, int64_t n, uint32_t size) { /* _reserve */
    if (n > l->cap) wrk_list_set_cap(l, n, size);
}
/* Room for n more; grows geometrically. */
static void wrk_list_room(wrk_list *l, wr_len n, size_t size) { /* _room */
    if (l->cap - l->len < n) {
        int64_t need = (int64_t)l->len + n, twice = (int64_t)l->cap * 2;
        wrk_list_set_cap(l, need > twice ? need : twice, size);
    }
}

static void *wrk_list_insert(wrk_list *l, int64_t i, uint32_t size) { /* _insert */
    wr_len k = wr_clamp(i, l->len);
    if (l->len == l->cap) wrk_list_grow(l, size);
    char *at = l->data + (size_t)k * size;
    memmove(at + size, at, (size_t)(l->len - k) * size);
    l->len++;
    return at;
}
static void wrk_list_cut(wrk_list *l, int64_t k, uint32_t size) { /* _remove_at */
    char *at = l->data + (size_t)k * size;
    memmove(at, at + size, (size_t)(l->len - k - 1) * size);
    l->len--;
}

static void wrk_list_clear(wrk_list *l, const wrk_elem *e) { /* _clear */
    if (e->kind == WRK_PLAIN) {
        l->len = 0;
        return;
    }
    /* Releasing may run __del__, which may use this list again. */
    char *data = l->data;
    wr_len len = l->len, cap = l->cap;
    l->data = NULL;
    l->len = l->cap = 0;
    wrk_release_all(data, len, e);
    wr_free(data, (size_t)cap * e->size);
}

/* Appends n elements; src must stay valid when l grows. */
WR_INLINE void wrk_list_put(wrk_list *l, const char *src, wr_len n, const wrk_elem *e) { /* _put */
    if (n > 0) {
        char *to = l->data + (size_t)l->len * e->size;
        wrk_copy(to, src, (size_t)n * e->size);
        if (e->kind != WRK_PLAIN) wrk_retain_all(to, n, e);
        l->len += n;
    }
}

static wrk_list *wrk_list_of(const void *data, int64_t n, const wrk_elem *e) { /* _of */
    wrk_list *r = wrk_list_new(n, e->size);
    wrk_list_put(r, (const char *)data, (wr_len)n, e);
    return r;
}
static wrk_list *wrk_list_slice(const wrk_list *l, int64_t lo, int64_t hi, const wrk_elem *e) { /* _slice */
    wr_len a = wr_clamp(lo, l->len), b = wr_clamp(hi, l->len);
    return b > a ? wrk_list_of(l->data + (size_t)a * e->size, b - a, e) : wrk_list_new(0, e->size);
}
static wrk_list *wrk_list_copy(const wrk_list *l, const wrk_elem *e) { /* _copy */
    return wrk_list_of(l->data, l->len, e);
}
static wrk_list *wrk_list_concat(const wrk_list *a, const wrk_list *b, const wrk_elem *e) { /* _concat */
    wrk_list *r = wrk_list_new((int64_t)a->len + b->len, e->size);
    wrk_list_put(r, a->data, a->len, e);
    wrk_list_put(r, b->data, b->len, e);
    return r;
}
static void wrk_list_extend(wrk_list *l, const wrk_list *o, const wrk_elem *e) { /* _extend */
    wr_len n = o->len;
    wrk_list_room(l, n, e->size);
    wrk_list_put(l, o->data, n, e);
}

/* Fills `total` bytes with copies of the first `n`. They are collected into a block that stays in the nearest cache. */
static void wrk_fill(char *p, size_t n, size_t total) {
    size_t done = n, block;
    while (done < total && done < 2048) {
        size_t part = done < total - done ? done : total - done;
        memcpy(p + done, p, part);
        done += part;
    }
    for (block = done; done < total;) {
        size_t part = block < total - done ? block : total - done;
        memcpy(p + done, p, part);
        done += part;
    }
}

static wrk_list *wrk_list_repeat(const wrk_list *l, int64_t n, const wrk_elem *e) { /* _repeat */
    int64_t total;
    if (n <= 0 || l->len == 0) return wrk_list_new(0, e->size);
    if (__builtin_mul_overflow((int64_t)l->len, n, &total)) wr_panic("out of memory", 0);
    wrk_list *r = wrk_list_new(total, e->size);
    size_t once = (size_t)l->len * e->size;
    if (e->size == 1 && l->len == 1) {
        memset(r->data, l->data[0], (size_t)total);
    } else {
        wrk_copy(r->data, l->data, once);
        wrk_fill(r->data, once, (size_t)total * e->size);
    }
    r->len = (wr_len)total;
    if (e->kind != WRK_PLAIN) wrk_retain_all(r->data, r->len, e);
    return r;
}

static void wrk_list_reverse(wrk_list *l, uint32_t size) { /* _reverse */
    if (l->len < 2) return;
    char *a = l->data, *b = l->data + (size_t)(l->len - 1) * size;
    if (size == 8) { /* most lists */
        for (; a < b; a += 8, b -= 8) wrk_exchange(a, b, 8);
        return;
    }
    for (; a < b; a += size, b -= size) wrk_exchange(a, b, size);
}
static void wrk_list_swap(wrk_list *l, int64_t i, int64_t j, uint32_t size) { /* _swap */
    if (i != j) wrk_exchange(l->data + (size_t)i * size, l->data + (size_t)j * size, size);
}

/* -------------------------------------------------- list[str] and list[u8] */

static void wrk_push_str(wrk_list *l, wr_str *s) { /* _push; takes s */
    if (WR_UNLIKELY(l->len == l->cap)) wrk_list_grow(l, sizeof s);
    ((wrk_ref *)(void *)l->data)[l->len++] = s;
}

static wrk_list *wrk_split(const wr_str *s, const wr_str *sep, wr_loc loc) {
    if (sep->len == 0) wr_panic("empty separator", loc);
    wrk_list *l = wrk_list_new(0, sizeof(wr_str *));
    int64_t off = 0;
    for (wr_str *x; (x = wr_str_split_next(s, sep, &off)) != NULL;) wrk_push_str(l, x);
    return l;
}
static wrk_list *wrk_split_ws(const wr_str *s) {
    wrk_list *l = wrk_list_new(0, sizeof(wr_str *));
    int64_t off = 0;
    for (wr_str *x; (x = wr_str_split_ws_next(s, &off)) != NULL;) wrk_push_str(l, x);
    return l;
}
static wr_str *wrk_join(const wr_str *sep, const wrk_list *l) {
    return wr_str_join(sep, (wr_str *const *)(void *)l->data, l->len);
}
static wrk_list *wrk_list_dir(const wr_str *path) {
    wr_str *names = wr_list_dir_joined(path);
    if (!names) return NULL;
    wrk_list *l = wrk_list_new(0, sizeof(wr_str *));
    int64_t off = 0;
    for (wr_str *x; (x = wr_names_next(names, &off)) != NULL;) wrk_push_str(l, x);
    wr_str_release(names);
    return l;
}
static wrk_list *wrk_args(void) {
    int64_t n = wr_arg_count();
    wrk_list *l = wrk_list_new(n, sizeof(wr_str *));
    for (int64_t i = 0; i < n; i++) wrk_push_str(l, wr_arg_at(i));
    return l;
}
static wrk_list *wrk_read_bytes(const wr_str *path) {
    wr_str *s = wr_load_file(path);
    if (!s) return NULL;
    wrk_list *l = wrk_list_new(s->len, 1);
    if (s->len) memcpy(l->data, s->data, (size_t)s->len);
    l->len = s->len;
    wr_str_free(s);
    return l;
}
static bool wrk_write_bytes(const wr_str *path, const wrk_list *l, int64_t how) {
    return wr_store_file(path, l->data, l->len, how);
}

/* ---------------------------------------------------------- dicts and sets */

#define WRK_HASH(p) (*(wrk_half *)(void *)(p))
#define WRK_KEY(p) ((p) + 8)

/* Bytes of a key that is passed by address. */
WR_INLINE size_t wrk_key_size(const wrk_entry *e) { return e->val - 8; }
/* A buffer for a copy of a key or of an entry. */
#define WRK_BUFFER(name, size) wrk_word name[((size) + 7) / 8]

static wrk_table *wrk_table_new(void) { /* _new */
    wrk_table *d = (wrk_table *)wr_alloc(sizeof(wrk_table));
    d->rc = 1;
    d->shift = 32;
    d->len = d->used = d->cap = d->last = d->head = 0;
    d->ent = NULL;
    d->idx = NULL;
    return d;
}

static void wrk_table_free_storage(char *ent, wr_len used, wr_len cap, wr_slot *idx, uint32_t shift,
                                   const wrk_entry *e) { /* _free_storage */
    if (e->release) {
        char *p = ent;
        for (wr_len i = 0; i < used; i++, p += e->size)
            if (WRK_HASH(p)) e->release(p);
    }
    wr_free(ent, (size_t)cap * e->size);
    if (idx) wr_free(idx, wr_index_bytes(shift));
}

static void wrk_table_end(void *p);

static WR_HOT_NOINLINE void wrk_table_drop(wrk_table *d, const wrk_entry *e) { /* _drop */
    if (e->deep) {
        if (WR_UNLIKELY(wr_drop_depth >= WR_DROP_LIMIT)) {
            /* Nobody will look for a key in it any more. */
            memcpy(&d->last, &e, sizeof e);
            wr_drop_defer(d, wrk_table_end);
            return;
        }
        wr_drop_depth++;
    }
    wrk_table_free_storage(d->ent, d->used, d->cap, d->idx, d->shift, e);
    wr_free(d, sizeof(wrk_table));
    WR_DROP_LEAVE(e->deep)
}

/* Drops a table whose turn has come. */
static void wrk_table_end(void *p) {
    const wrk_entry *e;
    memcpy(&e, &((wrk_table *)p)->last, sizeof e);
    wrk_table_drop((wrk_table *)p, e);
}

/* Moves the live entries together and makes room for at least `want` of them. */
static WR_HOT_NOINLINE void wrk_table_resize(wrk_table *d, int64_t want, const wrk_entry *e) { /* _resize */
    uint32_t shift;
    size_t size = e->size;
    wr_len cap = wr_table_room((wr_len)want, &shift);
    if (e->user) wr_table_changes++;
    if (d->idx) wr_free(d->idx, wr_index_bytes(d->shift));
    if (d->len == d->used) {
        d->ent = (char *)wr_realloc(d->ent, (size_t)d->cap * size, wrk_bytes(cap, size));
    } else {
        char *ent = (char *)wr_alloc(wrk_bytes(cap, size)), *to = ent, *p = d->ent;
        for (wr_len i = 0; i < d->used; i++, p += size) {
            if (!WRK_HASH(p)) continue;
            wrk_copy(to, p, size);
            to += size;
        }
        wr_free(d->ent, (size_t)d->cap * size);
        d->ent = ent;
        d->used = d->len;
        d->head = 0;
    }
    d->cap = cap;
    d->shift = shift;
    d->idx = NULL;
    if (shift < 32) {
        d->idx = (wr_slot *)wr_alloc(wr_index_bytes(shift));
        memset(d->idx, 0, wr_index_bytes(shift));
        const char *p = d->ent;
        for (wr_len i = 0; i < d->used; i++, p += size) wr_index_put(d->idx, shift, WRK_HASH(p), i);
    }
}

/* New entry for a key that is not in the table; the caller writes the key. */
WR_INLINE char *wrk_table_add_new(wrk_table *d, uint32_t h, const wrk_entry *e) { /* _add_new */
    if (WR_UNLIKELY(d->used == d->cap)) wrk_table_resize(d, d->len + d->len / 2 + 1, e);
    wr_len i = d->used++;
    char *p = d->ent + (size_t)i * e->size;
    WRK_HASH(p) = h;
    d->len++;
    d->last = i;
    if (d->idx) wr_index_put(d->idx, d->shift, h, i);
    return p;
}

/* The value that a new entry has until the caller has assigned another one. */
WR_INLINE void *wrk_table_zero_value(char *p, const wrk_entry *e) {
    char *val = p + e->val;
    size_t size = e->size - e->val;
    if (WR_LIKELY(size == 8)) *(wrk_word *)(void *)val = 0;
    else memset(val, 0, size);
    return val;
}

/* What `get` returns for a found entry. */
WR_INLINE void *wrk_table_value(char *p, const wrk_entry *e) { return p + (e->val == e->size ? 8 : e->val); }

/* Takes entry d->last out of the table. */
static WR_HOT_NOINLINE bool wrk_table_take(wrk_table *d, const wrk_entry *e) { /* second half of _remove */
    wr_len i = d->last;
    size_t size = e->size;
    char *p = d->ent + (size_t)i * size;
    uint32_t h = WRK_HASH(p);
    WRK_BUFFER(old, e->release ? size : 8);
    if (e->user) wr_table_changes++;
    if (e->release) wrk_copy(old, p, size);
    WRK_HASH(p) = 0;
    d->len--;
    if (d->idx) wr_index_remove(d->idx, d->shift, h, i);
    while (d->used > 0 && !WRK_HASH(d->ent + (size_t)(d->used - 1) * size)) d->used--;
    if (d->len == 0) d->head = 0;
    else while (!WRK_HASH(d->ent + (size_t)d->head * size)) d->head++;
    /* Last, because it may run __del__, which may use this table again. */
    if (e->release) e->release(old);
    return true;
}

static void wrk_table_clear(wrk_table *d, const wrk_entry *e) { /* _clear */
    if (e->user) wr_table_changes++;
    char *ent = d->ent;
    wr_slot *idx = d->idx;
    wr_len used = d->used, cap = d->cap;
    uint32_t shift = d->shift;
    d->ent = NULL;
    d->idx = NULL;
    d->len = d->used = d->cap = d->last = d->head = 0;
    d->shift = 32;
    wrk_table_free_storage(ent, used, cap, idx, shift, e);
}

static wrk_table *wrk_table_copy(wrk_table *d, const wrk_entry *e) { /* _copy */
    wrk_table *r = wrk_table_new();
    if (!d->len) return r;
    size_t size = e->size;
    bool dense = d->len == d->used;
    wrk_table_resize(r, d->len, e);
    if (dense) {
        memcpy(r->ent, d->ent, (size_t)d->len * size);
    } else {
        char *to = r->ent, *p = d->ent;
        for (wr_len i = 0; i < d->used; i++, p += size) {
            if (!WRK_HASH(p)) continue;
            wrk_copy(to, p, size);
            to += size;
        }
    }
    r->len = r->used = d->len;
    if (r->idx && dense && r->shift == d->shift) {
        memcpy(r->idx, d->idx, wr_index_bytes(r->shift));
    } else if (r->idx) {
        const char *p = r->ent;
        for (wr_len i = 0; i < r->used; i++, p += size) wr_index_put(r->idx, r->shift, WRK_HASH(p), i);
    }
    if (e->retain) {
        char *p = r->ent;
        for (wr_len i = 0; i < r->used; i++, p += size) e->retain(p);
    }
    return r;
}

static int64_t wrk_table_next(const wrk_table *d, int64_t pos, const wrk_entry *e) { /* _next */
    for (; pos < d->used; pos++) {
        if (WRK_HASH(d->ent + (size_t)pos * e->size)) return pos;
        if (pos < d->head) pos = d->head - 1;
    }
    return -1;
}
static void *wrk_table_at(const wrk_table *d, int64_t pos, const wrk_entry *e, wr_loc loc) { /* _entry */
    if (WR_LIKELY((uint64_t)pos < (uint64_t)d->used)) {
        char *p = d->ent + (size_t)pos * e->size;
        if (WR_LIKELY(WRK_HASH(p))) return p;
    }
    wr_panic("collection changed during iteration", loc);
}

/* ---- search */

/* Short texts are compared without a call. Both have the same length. */
WR_INLINE bool wrk_same_bytes(const char *a, const char *b, size_t n) {
    uint64_t x, y;
    if (n >= 8) {
        if (n > 32) return memcmp(a, b, n) == 0;
        size_t last = n - 8;
        for (size_t i = 0; i < last; i += 8) {
            memcpy(&x, a + i, 8);
            memcpy(&y, b + i, 8);
            if (x != y) return false;
        }
        memcpy(&x, a + last, 8);
        memcpy(&y, b + last, 8);
        return x == y;
    }
    if (n >= 4) {
        uint32_t v, w;
        memcpy(&v, a, 4);
        memcpy(&w, b, 4);
        if (v != w) return false;
        memcpy(&v, a + n - 4, 4);
        memcpy(&w, b + n - 4, 4);
        return v == w;
    }
    return n == 0 || (a[0] == b[0] && a[n >> 1] == b[n >> 1] && a[n - 1] == b[n - 1]);
}

/* For every way to pass a key: is it the one of the entry at p? The hashes are equal already. */
WR_INLINE bool wrk_eq_i(const char *p, int64_t k, const wrk_entry *e) {
    (void)e;
    return *(const wrk_word *)(const void *)WRK_KEY(p) == (uint64_t)k;
}
WR_INLINE bool wrk_eq_f(const char *p, double k, const wrk_entry *e) {
    double x;
    (void)e;
    memcpy(&x, WRK_KEY(p), 8);
    return wr_key_eq_float(x, k);
}
WR_INLINE bool wrk_eq_s(const char *p, const wr_str *k, const wrk_entry *e) {
    const wr_str *x = (const wr_str *)*(const wrk_ref *)(const void *)WRK_KEY(p);
    (void)e;
    return x == k || (x->len == k->len && wrk_same_bytes(x->data, k->data, (size_t)k->len));
}
WR_INLINE bool wrk_eq_u(const char *p, const void *k, const wrk_entry *e) { return e->eq(WRK_KEY(p), k); }

WR_INLINE uint32_t wrk_hash_i(int64_t k, const wrk_entry *e) { return (void)e, wr_hash_key_int(k); }
WR_INLINE uint32_t wrk_hash_f(double k, const wrk_entry *e) { return (void)e, wr_hash_key_f64(k); }
WR_INLINE uint32_t wrk_hash_s(const wr_str *k, const wrk_entry *e) { return (void)e, wr_hash_key_str(k); }
WR_INLINE uint32_t wrk_hash_u(const void *k, const wrk_entry *e) { return wr_mix((uint64_t)e->hash(k)); }

/* Is the entry at p the one? 1 yes, 0 no, -1 the table has changed. */
static int wrk_same_user(const char *p, const void *k, const wrk_entry *e) { /* _same */
    WRK_BUFFER(own, wrk_key_size(e));
    uint64_t before = wr_table_changes;
    memcpy(own, WRK_KEY(p), wrk_key_size(e));
    if (e->retain_key) e->retain_key(own);
    bool same = e->eq(own, k);
    if (e->release_key) e->release_key(own);
    return wr_table_changes != before ? -1 : same;
}

/* The search when comparing keys runs code of the program: it may raise, and it may change this very table. */
static WR_NOINLINE char *wrk_find_user(wrk_table *d, const void *k, uint32_t h, const wrk_entry *e) { /* _find_user */
again:
    if (wr_err) return NULL;
    for (uint32_t i = d->idx ? h >> d->shift : 0;; i = d->idx ? (i + 1) & (0xFFFFFFFFu >> d->shift) : i + 1) {
        wr_len at = d->idx ? (wr_len)d->idx[i].pos - 1 : (wr_len)i < d->used ? (wr_len)i : -1;
        if (at < 0) return NULL;
        char *p = d->ent + (size_t)at * e->size;
        if (WRK_HASH(p) != h) continue;
        int same = wrk_same_user(p, k, e);
        if (same < 0 || wr_err) goto again;
        if (same) {
            d->last = at;
            return p;
        }
    }
}

/* wrk_search: the entry of a key, or NULL; d->last is its number then.
 * wrk_search_last: first tries the entry of the previous lookup: `d[k] = d.get(k) + 1`. */
#define WRK_SEARCH_FNS(S, K) \
    WR_INLINE char *wrk_search_##S(wrk_table *d, K k, uint32_t h, const wrk_entry *e) { /* _find */ \
        const wr_slot *idx = d->idx; \
        if (!idx) { \
            char *p = d->ent; \
            for (wr_len i = 0, n = d->used; i < n; i++, p += e->size) \
                if (WRK_HASH(p) == h && wrk_eq_##S(p, k, e)) { \
                    d->last = i; \
                    return p; \
                } \
            return NULL; \
        } \
        uint32_t shift = d->shift; \
        for (uint32_t i = h >> shift;; i = (i + 1) & (0xFFFFFFFFu >> shift)) { \
            uint32_t pos = idx[i].pos; \
            if (!pos) return NULL; \
            if (idx[i].hash != h) continue; \
            size_t at = pos - 1; \
            char *p = d->ent + at * e->size; \
            if (wrk_eq_##S(p, k, e)) { \
                d->last = (wr_len)at; \
                return p; \
            } \
        } \
    } \
    WR_INLINE char *wrk_search_last_##S(wrk_table *d, K k, uint32_t h, const wrk_entry *e) { /* _refind */ \
        wr_len i = d->last; \
        if (i < d->used) { \
            char *p = d->ent + (size_t)i * e->size; \
            if (WRK_HASH(p) == h && wrk_eq_##S(p, k, e)) return p; \
        } \
        return wrk_search_##S(d, k, h, e); \
    }
WRK_SEARCH_FNS(i, int64_t)
WRK_SEARCH_FNS(f, double)
WRK_SEARCH_FNS(s, const wr_str *)
WRK_SEARCH_FNS(u, const void *)

#define wrk_find_i wrk_search_i
#define wrk_find_f wrk_search_f
#define wrk_find_s wrk_search_s
WR_INLINE char *wrk_find_u(wrk_table *d, const void *k, uint32_t h, const wrk_entry *e) {
    return e->user ? wrk_find_user(d, k, h, e) : wrk_search_u(d, k, h, e);
}
#define wrk_refind_i wrk_search_last_i
#define wrk_refind_f wrk_search_last_f
#define wrk_refind_s wrk_search_last_s
WR_INLINE char *wrk_refind_u(wrk_table *d, const void *k, uint32_t h, const wrk_entry *e) {
    return e->user ? wrk_find_user(d, k, h, e) : wrk_search_last_u(d, k, h, e);
}

/* ---- new entries: these write the key and count one more reference to it */

WR_INLINE char *wrk_enter_i(wrk_table *d, int64_t k, uint32_t h, const wrk_entry *e) {
    char *p = wrk_table_add_new(d, h, e);
    *(wrk_word *)(void *)WRK_KEY(p) = (uint64_t)k;
    return p;
}
WR_INLINE char *wrk_enter_f(wrk_table *d, double k, uint32_t h, const wrk_entry *e) {
    char *p = wrk_table_add_new(d, h, e);
    memcpy(WRK_KEY(p), &k, 8);
    return p;
}
WR_INLINE char *wrk_enter_s(wrk_table *d, const wr_str *k, uint32_t h, const wrk_entry *e) {
    wr_str *own = wr_str_retain((wr_str *)(uintptr_t)k);
    char *p = wrk_table_add_new(d, h, e);
    *(wrk_ref *)(void *)WRK_KEY(p) = own;
    return p;
}
static char *wrk_enter_u(wrk_table *d, const void *k, uint32_t h, const wrk_entry *e) {
    /* The key may lie in this very table, whose entries are about to move. */
    WRK_BUFFER(own, wrk_key_size(e));
    memcpy(own, k, wrk_key_size(e));
    if (e->retain_key) e->retain_key(own);
    char *p = wrk_table_add_new(d, h, e);
    memcpy(WRK_KEY(p), own, wrk_key_size(e));
    if (e->user) wr_table_changes++;
    return p;
}

/* ---- the key is missing */

_Noreturn static WR_NOINLINE void wrk_bad_key_i(int64_t k, const wrk_entry *e, wr_loc loc) {
    switch (e->missing) {
    case 1: wr_badkey_i64(k, loc);
    case 2: wr_badkey_u64((uint64_t)k, loc);
    case 5: wr_badkey_bool(k, loc);
    default: wr_badkey_other(k, loc);
    }
}
_Noreturn static WR_NOINLINE void wrk_bad_key_f(double k, const wrk_entry *e, wr_loc loc) {
    if (e->missing == 4) wr_badkey_f32((float)k, loc);
    wr_badkey_f64(k, loc);
}
_Noreturn static WR_NOINLINE void wrk_bad_key_s(const wr_str *k, const wrk_entry *e, wr_loc loc) {
    (void)e;
    wr_badkey_str(k, loc);
}
_Noreturn static WR_NOINLINE void wrk_bad_key_u(const void *k, const wrk_entry *e, wr_loc loc) {
    (void)k, (void)e;
    wr_badkey_other(k, loc);
}

/* ---- the interface */

/* FAILED: the search ended with an error that is on its way now. */
#define WRK_TABLE_FNS(S, K, FAILED) \
    WR_INLINE void *wrk_look_up_##S(wrk_table *d, K k, const wrk_entry *e) { \
        if (d->len == 0) return NULL; \
        char *p = wrk_find_##S(d, k, wrk_hash_##S(k, e), e); \
        return p ? wrk_table_value(p, e) : NULL; \
    } \
    static WR_HOT_NOINLINE void *wrk_get_##S(wrk_table *d, K k, const wrk_entry *e) { /* _ptr, _has */ \
        return wrk_look_up_##S(d, k, e); \
    } \
    static WR_HOT_NOINLINE void *wrk_at_##S(wrk_table *d, K k, const wrk_entry *e, wr_loc loc) { /* _at */ \
        void *v = wrk_look_up_##S(d, k, e); \
        if (WR_UNLIKELY(!v)) wrk_bad_key_##S(k, e, loc); \
        return v; \
    } \
    static WR_HOT_NOINLINE void *wrk_put_##S(wrk_table *d, K k, const wrk_entry *e) { /* _set */ \
        uint32_t h = wrk_hash_##S(k, e); \
        char *p = wrk_refind_##S(d, k, h, e); \
        if (p) return p + e->val; \
        if (FAILED) return NULL; \
        return wrk_table_zero_value(wrk_enter_##S(d, k, h, e), e); \
    } \
    static WR_HOT_NOINLINE void wrk_add_##S(wrk_table *d, K k, const wrk_entry *e) { /* _add */ \
        uint32_t h = wrk_hash_##S(k, e); \
        if (!wrk_find_##S(d, k, h, e) && !(FAILED)) wrk_enter_##S(d, k, h, e); \
    } \
    static WR_HOT_NOINLINE bool wrk_remove_##S(wrk_table *d, K k, const wrk_entry *e) { /* _remove */ \
        return d->len != 0 && wrk_refind_##S(d, k, wrk_hash_##S(k, e), e) && wrk_table_take(d, e); \
    }
WRK_TABLE_FNS(i, int64_t, false)
WRK_TABLE_FNS(f, double, false)
WRK_TABLE_FNS(s, const wr_str *, false)
WRK_TABLE_FNS(u, const void *, e->user && wr_err)

/* --------------------------------------------------------- function values */

/* Finds the description of a function value by `key`. The table of the program is in no order, so the first search
 * makes an index: positions in `fns` + 1, by hash. */
static struct { uint32_t *at; uint32_t mask; } wrk_fns;

WR_INLINE uint32_t wrk_fn_slot(const void *key) { return wr_mix((uint64_t)(uintptr_t)key) >> 1; }

static WR_NOINLINE void wrk_fns_index(void) {
    int64_t n = wrk_program->fn_count;
    uint32_t size = 8;
    while (size < 2 * n) size *= 2;
    wrk_fns.at = (uint32_t *)wr_alloc(size * sizeof(uint32_t));
    WR_COUNT_LIVE(-1); /* stays until the end of the program */
    memset(wrk_fns.at, 0, size * sizeof(uint32_t));
    wrk_fns.mask = size - 1;
    for (int64_t i = 0; i < n; i++) {
        uint32_t k = wrk_fn_slot(wrk_program->fns[i].key);
        while (wrk_fns.at[k & wrk_fns.mask]) k++;
        wrk_fns.at[k & wrk_fns.mask] = (uint32_t)i + 1;
    }
}

/* NULL: a function that the program does not use as a value, for example one of the host. */
static const wrk_fn *wrk_fn_find(const wr_closure *c) {
    if (WR_UNLIKELY(!wrk_fns.at)) wrk_fns_index();
    /* Closures are told apart by what drops them; static ones have nothing to drop. */
    const void *key = c->drop ? (const void *)(uintptr_t)c->drop : (const void *)c;
    for (uint32_t k = wrk_fn_slot(key);; k++) {
        uint32_t i = wrk_fns.at[k & wrk_fns.mask];
        if (!i) return NULL;
        if (wrk_program->fns[i - 1].key == key) return &wrk_program->fns[i - 1];
    }
}

/* What lies at an offset of a closure. */
WR_INLINE void *wrk_held(const wr_closure *c, uint32_t at) {
    return *(const wrk_ref *)(const void *)((const char *)c + at);
}
#define WRK_FIRST_HELD 24

/* The function in a closure that only converts arguments and results, and its description: wr_fn_base. */
static const wr_closure *wrk_fn_base(const wr_closure *c, const wrk_fn **f) {
    while ((*f = wrk_fn_find(c)) && (*f)->wrapper) c = (const wr_closure *)wrk_held(c, WRK_FIRST_HELD);
    return c;
}

static bool wrk_fn_same(const wr_closure *a, const wr_closure *b) {
    const wrk_fn *f, *g;
    a = wrk_fn_base(a, &f);
    b = wrk_fn_base(b, &g);
    if (a == b) return true;
    if (!f || !g || !f->origin || f->origin != g->origin) return false;
    const void *x = f->bound ? wrk_held(a, WRK_FIRST_HELD) : NULL, *y = g->bound ? wrk_held(b, WRK_FIRST_HELD) : NULL;
    return x == y;
}
static int64_t wrk_fn_hash(const wr_closure *a) {
    const wrk_fn *f;
    a = wrk_fn_base(a, &f);
    uint32_t n = f ? f->origin : 0;
    const void *x = !n ? a : f->bound ? wrk_held(a, WRK_FIRST_HELD) : NULL;
    return wr_hash_combine((int64_t)n, wr_hash_i64((int64_t)(uintptr_t)x));
}

WR_LIT(wrk_nameless, 10, 10, "<function>"); /* one that the host made */
static wr_str *wrk_fn_name(const wr_closure *c) {
    for (;;) {
        const wrk_fn *f;
        c = wrk_fn_base(c, &f);
        if (!f) return wrk_nameless;
        if (!f->held) return f->name ? f->name : wrk_nameless;
        if (!f->held_fn) return (wr_str *)wrk_held(c, f->held);
        c = (const wr_closure *)wrk_held(c, f->held);
    }
}
static bool wrk_fn_is_class(const wr_closure *c) {
    const wrk_fn *f;
    wrk_fn_base(c, &f);
    return f && f->is_class;
}
static int64_t wrk_fn_id(const wr_closure *c) {
    const wrk_fn *f = wrk_fn_find(c);
    return f ? f->id : 0;
}
static wr_closure *wrk_fn_of(int64_t id) {
    const wrk_fn *f = wrk_program->fns;
    /* A negative id says that the function uses variables of the program, the library asks for it without the sign. */
    for (int64_t i = 0; id > 0 && i < wrk_program->fn_count; i++, f++)
        if (f->id == id || f->id == -id) return f->make ? f->make() : (wr_closure *)(uintptr_t)f->key;
    wr_panic("no such function", 0);
}

/* ---------------------------------------------- the runtime of all programs */

#if defined(WRK_CORE)
#include "kilat_sys.h"
#elif defined(WRK_WINDOWS)
#include "kilat_win.h"
#endif
#include "wear_rt.c"

/* --------------------------------------------------------------- checked run */

#if !defined(WRK_CHECKED)
/* Without the checks. NULL and static objects are allowed in both variants. */
static void *wrk_checked_alloc(size_t size) { return wr_alloc_any(size); }
static void wrk_checked_free(void *p, size_t size) { wr_free_any(p, size); }
static void wrk_checked_retain(void *p) {
    if (p) WR_RETAIN_RC(*(wrk_half *)p);
}
static bool wrk_checked_release(void *p) {
    wrk_half *rc = (wrk_half *)p;
    return rc && !(*rc & WR_IMMORTAL) && WRK_LESS(rc);
}
#endif

/* ----------------------------------------- native code of standard modules */

#if !defined(WRK_NO_MAIN)

#if !defined(WRK_WINDOWS)
#if !defined(WRK_CORE)
#include <netdb.h>
#include <netinet/in.h>
#include <netinet/tcp.h>
#include <sys/socket.h>
#endif
#include <sys/ioctl.h>
#include <sys/mman.h>
#include <sys/prctl.h>
#include <sys/utsname.h>
#include <sys/wait.h>
#endif

/* Two of these files say `inline` for functions that only exist in programs that declare them. Here all of them do. */
#define inline
#include "_host_native.c"
#include "_process_native.c"
#if defined(WRK_CORE)
static double wr_time_cpu(void) { return wr_clock(CLOCK_PROCESS_CPUTIME_ID); }
static int64_t wr_time_pid(void) { return getpid(); }
#elif defined(WRK_SMALL)
static double wr_time_cpu(void) { return (double)clock() / CLOCKS_PER_SEC; }
static int64_t wr_time_pid(void) { return GetCurrentProcessId(); }
#else
#include "time_native.c"
#include "http_native.c"
#include "game_native.c"
#endif
#undef inline

/* ------------------------------------------------------------------- start */

static void wrk_no_sse41(int sig) {
    (void)sig;
    wr_panic("this program needs a processor with SSE4.1", 0);
}

/* Generated code rounds with an instruction of SSE4.1, which all processors since 2008 have. */
static void wrk_check_processor(void) {
#if defined(WRK_WINDOWS)
    unsigned a = 1, b, c = 0, d;
    __asm__ volatile("cpuid" : "+a"(a), "=b"(b), "+c"(c), "=d"(d));
    if (!(c >> 19 & 1)) wrk_no_sse41(0);
#else
    /* Trying it takes no time. Asking with `cpuid` does on a virtual machine, where the host has to answer: as long as
     * a tenth of the start of a program. */
    double x = 0.5;
    signal(SIGILL, wrk_no_sse41);
    __asm__ volatile("roundsd $1, %0, %0" : "+x"(x));
    signal(SIGILL, SIG_DFL);
#endif
}

int main(int argc, char **argv) {
    wr_rt_init(argc, argv);
    wrk_check_processor();
#if defined(WRK_CHECKED)
    wrk_check_start();
#endif
    wrk_program->run();
    if (wr_err) wrk_program->uncaught();
    wr_rt_finish();
    return 0;
}

/* What the small variants lack, for the table of names that build.rs writes behind this file. The linker takes the full
 * variant when a program uses one of these. */
#if defined(WRK_SMALL)
#define wr_sin wrk_missing
#define wr_cos wrk_missing
#define wr_tan wrk_missing
#define wr_asin wrk_missing
#define wr_acos wrk_missing
#define wr_atan wrk_missing
#define wr_atan2 wrk_missing
#define wr_sinh wrk_missing
#define wr_cosh wrk_missing
#define wr_tanh wrk_missing
#define wr_exp wrk_missing
#define wr_log wrk_missing
#define wr_log2 wrk_missing
#define wr_log10 wrk_missing
#define wr_pow wrk_missing
#define wr_time_offset wrk_missing
#define wr_time_summer wrk_missing
#define wr_time_zone wrk_missing
#endif

#endif
