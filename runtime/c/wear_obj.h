/* WeaR runtime, second part: everything whose layout depends on the element types of the program.
 *
 * Included after wear_rt.h and before the generated program (one translation unit). The C backend
 * instantiates the WR_*_FNS macros once per list, dict and set type and adds the drop functions of
 * classes, enums and closures. The wasm interface at the end is described in docs/spec/WASM_GLUE.md.
 *
 * Ownership
 *   - Function parameters are borrowed unless the comment says "takes"; results are owned.
 *   - A reference that is moved out of a variable leaves NULL (or all zero) behind; every release
 *     function therefore accepts NULL.
 *   - Reading a slot (list element, field, dict value) yields a borrowed reference. The generator
 *     retains it when something could overwrite the slot while the reference is in use.
 *
 * Layout of heap objects: `uint32_t rc` first, then see below. Lengths are wr_len and data pointers
 * have the type of their element, so stores to elements do not alias them (strict aliasing).
 */
#ifndef WEAR_OBJ_H
#define WEAR_OBJ_H

#define WR_HOT_NOINLINE __attribute__((noinline))

/* Class instance. `cid` numbers the classes of the program depth first, so the subclasses of a class
 * are a contiguous range: a type test is one comparison, a method table is indexed by it. */
typedef struct wr_obj { uint32_t rc; uint32_t cid; } wr_obj;
/* Enum value with a payload; the payload follows. */
typedef struct wr_enum { uint32_t rc; uint32_t tag; } wr_enum;
/* Function value; captured variables follow. `fn` is cast to the real type at the call. */
typedef struct wr_closure {
    uint32_t rc;
    void (*fn)(void);
    void (*drop)(void *);
} wr_closure;
/* Shared by all weak references to one object; target becomes NULL when the object dies. */
typedef struct wr_weak { uint32_t rc; wr_obj *target; } wr_weak;
/* First member of classes that have weak references somewhere in the program. */
typedef struct wr_wobj { wr_obj h; wr_weak *weak; } wr_wobj;
/* Counted owner of one entry in the JavaScript handle table. */
typedef struct wr_jsval { uint32_t rc; int32_t handle; } wr_jsval;

/* The error that is being raised, or NULL. */
static wr_obj *wr_err;

#define wr_ret_none(x) (x)
#define wr_rel_none(x) ((void)0)

/* --------------------------------------------------- releasing long chains */

/* Objects of recursive types count their nesting while they release their fields. Beyond the limit
 * they are put on a list that the outermost release works off, so a list of a million nodes does
 * not overflow the C stack. */
#define WR_DROP_LIMIT 256
typedef struct { void *p; void (*drop)(void *); } wr_drop_item;
static uint32_t wr_drop_depth;
static wr_len wr_drop_len, wr_drop_cap;
static wr_drop_item *wr_drop_items;

static WR_NOINLINE void wr_drop_defer(void *p, void (*drop)(void *)) {
    if (wr_drop_len == wr_drop_cap) {
        wr_len cap = wr_drop_cap ? wr_drop_cap * 2 : 64;
        wr_drop_items = (wr_drop_item *)wr_realloc(wr_drop_items, (size_t)wr_drop_cap * sizeof(wr_drop_item),
                                                   (size_t)cap * sizeof(wr_drop_item));
        wr_drop_cap = cap;
    }
    wr_drop_items[wr_drop_len++] = (wr_drop_item){p, drop};
}

static WR_NOINLINE void wr_drop_drain(void) {
    wr_drop_depth = 1; /* nested releases must not start another drain */
    while (wr_drop_len) {
        wr_drop_item it = wr_drop_items[--wr_drop_len];
        it.drop(it.p);
    }
    wr_free(wr_drop_items, (size_t)wr_drop_cap * sizeof(wr_drop_item));
    wr_drop_items = NULL;
    wr_drop_cap = 0;
    wr_drop_depth = 0;
}

#define WR_DROP_ENTER(deep, p, self) \
    if (deep) { \
        if (WR_UNLIKELY(wr_drop_depth >= WR_DROP_LIMIT)) { wr_drop_defer(p, self); return; } \
        wr_drop_depth++; \
    }
#define WR_DROP_LEAVE(deep) \
    if (deep) { \
        if (--wr_drop_depth == 0 && WR_UNLIKELY(wr_drop_len != 0)) wr_drop_drain(); \
    }

/* Counting functions of a heap type X; they only need the struct and come before everything else,
 * because the element types of containers can refer to each other in any order. Only the variants
 * with `o` and the releases accept NULL. */
#define WR_RC_FNS(X) \
    static WR_HOT_NOINLINE void X##_drop(void *p); \
    WR_INLINE X *X##_retain(X *o) { o->rc++; return o; } \
    WR_INLINE X *X##_oretain(X *o) { if (o) o->rc++; return o; } \
    WR_INLINE void X##_release(X *o) { if (o && --o->rc == 0) X##_drop(o); }

WR_INLINE wr_str *wr_str_oretain(wr_str *s) { return s ? wr_str_retain(s) : s; }
WR_INLINE wr_obj *wr_obj_retain(wr_obj *o) { o->rc++; return o; }
WR_INLINE wr_obj *wr_obj_oretain(wr_obj *o) { if (o) o->rc++; return o; }
/* Values without payload are static objects. */
WR_INLINE wr_enum *wr_enum_retain(wr_enum *e) { WR_RETAIN_RC(e->rc); return e; }
WR_INLINE wr_enum *wr_enum_oretain(wr_enum *e) { return e ? wr_enum_retain(e) : e; }

/* Checked access to the payload of an optional reference. */
WR_INLINE void *wr_need(const void *p, wr_loc loc) {
    if (WR_UNLIKELY(!p)) wr_panic("value is none", loc);
    return (void *)(uintptr_t)p;
}

/* Checked access to a global variable that has no natural zero value. */
static bool wr_ending; /* the globals are being released */
WR_INLINE void *wr_need_global(const void *p, const char *msg, wr_loc loc) {
    if (WR_UNLIKELY(!p)) wr_panic(wr_ending ? "__del__ uses a global that was released at the end of the program" : msg, loc);
    return (void *)(uintptr_t)p;
}

/* ------------------------------------------------------------------- weak */

static wr_weak *wr_weak_new(wr_obj *o) { /* the class starts with wr_wobj */
    wr_wobj *w = (wr_wobj *)o;
    if (!w->weak) {
        w->weak = (wr_weak *)wr_alloc(sizeof(wr_weak));
        w->weak->rc = 1; /* held by the object */
        w->weak->target = o;
    }
    w->weak->rc++;
    return w->weak;
}
WR_INLINE wr_weak *wr_weak_retain(wr_weak *w) { w->rc++; return w; }
WR_INLINE wr_weak *wr_weak_oretain(wr_weak *w) { if (w) w->rc++; return w; }
WR_INLINE void wr_weak_release(wr_weak *w) {
    if (w && --w->rc == 0) wr_free(w, sizeof(wr_weak));
}
WR_INLINE wr_obj *wr_weak_get(const wr_weak *w) {
    wr_obj *o = w->target;
    if (o) o->rc++;
    return o;
}
/* Before __del__ and before the fields go away. */
WR_INLINE void wr_weak_clear(wr_obj *o) {
    wr_wobj *w = (wr_wobj *)o;
    wr_weak *box = w->weak;
    if (WR_UNLIKELY(box != NULL)) {
        w->weak = NULL;
        box->target = NULL;
        wr_weak_release(box);
    }
}

/* ---------------------------------------------------------------- closures */

WR_INLINE wr_closure *wr_closure_retain(wr_closure *c) { WR_RETAIN_RC(c->rc); return c; }
WR_INLINE wr_closure *wr_closure_oretain(wr_closure *c) { return c ? wr_closure_retain(c) : c; }
WR_INLINE void wr_closure_release(wr_closure *c) {
    if (c && !(c->rc & WR_IMMORTAL) && --c->rc == 0) c->drop(c);
}

/* -------------------------------------------------------------- JavaScript */

#if defined(WR_WASM)
__attribute__((import_module("env"), import_name("wr_js_drop"))) void wr_js_drop(int32_t handle);
#else
static void wr_js_drop(int32_t handle) { (void)handle; }
#endif
static wr_jsval *wr_jsval_new(int32_t handle) {
    wr_jsval *v = (wr_jsval *)wr_alloc(sizeof(wr_jsval));
    v->rc = 1;
    v->handle = handle;
    return v;
}
WR_INLINE wr_jsval *wr_jsval_retain(wr_jsval *v) { v->rc++; return v; }
WR_INLINE wr_jsval *wr_jsval_oretain(wr_jsval *v) { if (v) v->rc++; return v; }
WR_INLINE void wr_jsval_release(wr_jsval *v) {
    if (v && --v->rc == 0) {
        wr_js_drop(v->handle);
        wr_free(v, sizeof(wr_jsval));
    }
}

/* ----------------------------------------------------------------- numbers */

/* Arithmetic that needs more than a C operator. Everything else is emitted as plain operators, which
 * wrap because the program is compiled with -fwrapv. `WR_OVF` is reached in debug builds only. */
#define WR_OVF(loc) wr_panic("integer overflow", loc)

#define WR_INT_FNS(N, T, U, SIGNED, MIN, BITS) \
    WR_INLINE T wr_add_##N(T a, T b, wr_loc loc) { \
        T r; if (WR_UNLIKELY(__builtin_add_overflow(a, b, &r))) WR_OVF(loc); return r; } \
    WR_INLINE T wr_sub_##N(T a, T b, wr_loc loc) { \
        T r; if (WR_UNLIKELY(__builtin_sub_overflow(a, b, &r))) WR_OVF(loc); return r; } \
    WR_INLINE T wr_mul_##N(T a, T b, wr_loc loc) { \
        T r; if (WR_UNLIKELY(__builtin_mul_overflow(a, b, &r))) WR_OVF(loc); return r; } \
    WR_INLINE T wr_neg_##N(T a, wr_loc loc) { return wr_sub_##N(0, a, loc); } \
    WR_INLINE T wr_div_##N(T a, T b, wr_loc loc) { \
        if (WR_UNLIKELY(b == 0)) wr_panic("integer division by zero", loc); \
        if (!(SIGNED)) return (T)(a / b); \
        if (WR_UNLIKELY(b == (T)-1)) return WR_NEG_CHECKED(N, T, U, a, MIN, loc); \
        T q = (T)(a / b), r = (T)(a % b); \
        return (T)(q - ((r != 0) & ((r ^ b) < 0))); \
    } \
    WR_INLINE T wr_mod_##N(T a, T b, wr_loc loc) { \
        if (WR_UNLIKELY(b == 0)) wr_panic("integer division by zero", loc); \
        if (!(SIGNED)) return (T)(a % b); \
        if (WR_UNLIKELY(b == (T)-1)) return 0; \
        T r = (T)(a % b); \
        return (T)(r + (((r != 0) & ((r ^ b) < 0)) ? b : 0)); \
    } \
    WR_INLINE T wr_shl_##N(T a, T n, wr_loc loc) { \
        if ((SIGNED) && WR_UNLIKELY(n < (T)1 && n != 0)) wr_panic("negative shift count", loc); \
        return WR_UNLIKELY((uint64_t)n >= (BITS)) ? (T)0 : (T)((uint64_t)a << (uint64_t)n); \
    } \
    WR_INLINE T wr_shr_##N(T a, T n, wr_loc loc) { \
        if ((SIGNED) && WR_UNLIKELY(n < (T)1 && n != 0)) wr_panic("negative shift count", loc); \
        if (WR_UNLIKELY((uint64_t)n >= (BITS))) return ((SIGNED) && a < (T)1 && a != 0) ? (T)-1 : (T)0; \
        return (T)(a >> n); \
    }
#if defined(WR_DEBUG)
#define WR_NEG_CHECKED(N, T, U, a, MIN, loc) ((a) == (MIN) ? (WR_OVF(loc), (T)0) : (T)-(a))
#else
#define WR_NEG_CHECKED(N, T, U, a, MIN, loc) ((T)((U)0 - (U)(a)))
#endif
WR_INT_FNS(i8, int8_t, uint8_t, 1, INT8_MIN, 8)
WR_INT_FNS(i16, int16_t, uint16_t, 1, INT16_MIN, 16)
WR_INT_FNS(i32, int32_t, uint32_t, 1, INT32_MIN, 32)
WR_INT_FNS(i64, int64_t, uint64_t, 1, INT64_MIN, 64)
WR_INT_FNS(u8, uint8_t, uint8_t, 0, 0, 8)
WR_INT_FNS(u16, uint16_t, uint16_t, 0, 0, 16)
WR_INT_FNS(u32, uint32_t, uint32_t, 0, 0, 32)
WR_INT_FNS(u64, uint64_t, uint64_t, 0, 0, 64)

/* Same result as Python's float // and %, except that infinity div 2 is infinity. */
WR_INLINE double wr_fmod_floor(double a, double b) {
    double m = wr_fmod(a, b);
    if (m != 0) {
        if ((b < 0) != (m < 0)) m += b;
        return m;
    }
    return b == b && a == a && m == m ? __builtin_copysign(0.0, b) : m;
}
static double wr_fdiv_exact(double a, double b, double q);
WR_INLINE double wr_fdiv_floor(double a, double b) {
    double q = a / b, f = wr_floor(q);
    return WR_LIKELY(q != f) ? f : wr_fdiv_exact(a, b, f);
}

/* Float to int: truncates, saturates, NaN gives 0. LO and HI are the first doubles outside the range. */
#define WR_F2I(N, T, LO, HI, MIN, MAX) \
    WR_INLINE T wr_f2i_##N(double x) { \
        if (WR_LIKELY(x > (LO) && x < (HI))) return (T)x; \
        return x >= (HI) ? (MAX) : x <= (LO) ? (MIN) : (T)0; \
    }
WR_F2I(i8, int8_t, -129.0, 128.0, INT8_MIN, INT8_MAX)
WR_F2I(i16, int16_t, -32769.0, 32768.0, INT16_MIN, INT16_MAX)
WR_F2I(i32, int32_t, -2147483649.0, 2147483648.0, INT32_MIN, INT32_MAX)
WR_F2I(i64, int64_t, -9223372036854775808.0, 9223372036854775808.0, INT64_MIN, INT64_MAX)
WR_F2I(u8, uint8_t, -1.0, 256.0, 0, UINT8_MAX)
WR_F2I(u16, uint16_t, -1.0, 65536.0, 0, UINT16_MAX)
WR_F2I(u32, uint32_t, -1.0, 4294967296.0, 0, UINT32_MAX)
WR_F2I(u64, uint64_t, -1.0, 18446744073709551616.0, 0, UINT64_MAX)

/* ----------------------------------------------------------------- strings */

/* Several pieces, joined with a single allocation. Numbers are formatted into buffers of the caller. */
typedef struct { const char *p; wr_len len; wr_len cps; } wr_part;
#define WR_PART_STR(s) {(s)->data, (s)->len, (s)->cps}

/* Defined in wear_rt.c: a string with room for cap bytes whose data the caller fills; makes *place
 * the only owner of a buffer with room for `need` bytes. */
static wr_str *wr_str_reserve(int64_t len, int64_t cps, int64_t cap);
static wr_str *wr_str_grow(wr_str *t, int64_t need);

/* Most pieces are short, a loop over bytes beats a call to memcpy for them. */
WR_INLINE char *wr_put_bytes(char *out, const char *p, wr_len n) {
    if (n == 1) { /* text is often built character by character */
        *out = *p;
    } else if (n <= 8) {
        if (n >= 4) {
            uint32_t a, b;
            memcpy(&a, p, 4);
            memcpy(&b, p + n - 4, 4);
            memcpy(out, &a, 4);
            memcpy(out + n - 4, &b, 4);
        } else if (n > 0) {
            char x = p[0], y = p[n >> 1], z = p[n - 1];
            out[0] = x;
            out[n >> 1] = y;
            out[n - 1] = z;
        }
    } else {
        memcpy(out, p, (size_t)n);
    }
    return out + n;
}

static wr_str *wr_concat_parts(int n, const wr_part *parts) {
    int64_t len = 0, cps = 0;
    for (int i = 0; i < n; i++) {
        len += parts[i].len;
        cps += parts[i].cps;
    }
    if (len == 0) return wr_str_from_cstr("");
    wr_str *s = wr_str_reserve(len, cps, len);
    char *out = s->data;
    for (int i = 0; i < n; i++) out = wr_put_bytes(out, parts[i].p, parts[i].len);
    return s;
}

/* s + bytes; takes s and appends in place when possible. The bytes must not be inside s. */
WR_INLINE wr_str *wr_str_plus_part(wr_str *s, const char *p, wr_len len, wr_len cps) {
    if (WR_UNLIKELY(s->rc != 1 || s->cap - s->len < len)) s = wr_str_grow(s, (int64_t)s->len + len);
    *wr_put_bytes(s->data + s->len, p, len) = 0;
    s->len += len;
    s->cps += cps;
    s->hash = 0;
    return s;
}
WR_INLINE wr_str *wr_str_plus(wr_str *s, const wr_str *t) { /* takes s; t may be s */
    if (WR_LIKELY(s->rc == 1 && s->cap - s->len >= t->len)) return wr_str_plus_part(s, t->data, t->len, t->cps);
    return wr_str_appended(s, t);
}
static WR_NOINLINE wr_str *wr_str_plus_wide(wr_str *s, int64_t cp, wr_loc loc) {
    wr_str *t = wr_str_chr(cp, loc);
    s = wr_str_plus(s, t);
    wr_str_release(t);
    return s;
}
WR_INLINE wr_str *wr_str_plus_chr(wr_str *s, int64_t cp, wr_loc loc) { /* takes s */
    if (WR_UNLIKELY((uint64_t)cp >= 128)) return wr_str_plus_wide(s, cp, loc);
    if (WR_UNLIKELY(s->rc != 1 || s->cap == s->len)) s = wr_str_grow(s, (int64_t)s->len + 1);
    wr_len n = s->len;
    s->data[n] = (char)cp;
    s->data[n + 1] = 0;
    s->len = n + 1;
    s->cps++;
    s->hash = 0;
    return s;
}
/* s + c, where c is one character with the first byte b */
WR_INLINE wr_str *wr_str_plus_char(wr_str *s, unsigned char b, const wr_str *c) { /* takes s */
    return WR_LIKELY(b < 128) ? wr_str_plus_chr(s, b, 0) : wr_str_plus(s, c);
}
WR_INLINE void wr_char_release(unsigned char b, wr_str *c) { /* those of ASCII are never freed */
    if (WR_UNLIKELY(b >= 128)) wr_str_release(c);
}
/* Puts back the text from before: `old` (taken) was held while something may have replaced *place. Nobody
 * could change it meanwhile, so if it is still there the next append can happen in place. */
WR_INLINE void wr_str_restore(wr_str **place, wr_str *old) {
    wr_str *now = *place;
    *place = old;
    wr_str_release(now);
}
WR_INLINE bool wr_str_is(const wr_str *s, const char *text, wr_len len) {
    return s->len == len && memcmp(s->data, text, (size_t)len) == 0;
}
WR_INLINE bool wr_key_same(const wr_str *a, const wr_str *b) {
    return a == b || (a->len == b->len && memcmp(a->data, b->data, (size_t)a->len) == 0);
}

/* ------------------------------------------------------------------- lists */

/* Position of element i. The common case is one unsigned comparison; the negative index is handled out
 * of line without a call that returns, so the compiler still knows that nothing in memory changed. */
WR_INLINE wr_len wr_idx(int64_t i, wr_len len, wr_loc loc) {
    if (WR_LIKELY((uint64_t)i < (uint64_t)len)) return (wr_len)i;
    int64_t k = (int64_t)((uint64_t)i + (uint64_t)len);
    if (WR_UNLIKELY((uint64_t)k >= (uint64_t)len)) wr_panic_index(i, len, loc);
    return (wr_len)k;
}

static size_t wr_bytes(int64_t count, size_t size) {
    if (WR_UNLIKELY((uint64_t)count > (uint64_t)PTRDIFF_MAX / size)) wr_panic("out of memory", 0);
    return (size_t)count * size;
}
/* Python's treatment of slice bounds. */
WR_INLINE wr_len wr_clamp(int64_t i, wr_len len) {
    if (i < 0) { i += len; return i < 0 ? 0 : (wr_len)i; }
    return i > len ? len : (wr_len)i;
}

#define WR_LIST_STRUCT(L, T) struct L { uint32_t rc; wr_len len; wr_len cap; T *data; };

/* L: struct name, T: element type, RC: 1 when elements hold references, RET/REL: retain (returns its
 * argument) and release one element, DEEP: the element type can contain lists of this type. */
#define WR_LIST_FNS(L, T, RC, RET, REL, DEEP) \
    static L *L##_new(int64_t cap) { \
        L *l = (L *)wr_alloc(sizeof(L)); \
        l->rc = 1; \
        l->len = 0; \
        l->cap = (wr_len)cap; \
        l->data = cap > 0 ? (T *)wr_alloc(wr_bytes(cap, sizeof(T))) : NULL; \
        return l; \
    } \
    static WR_HOT_NOINLINE void L##_drop(void *p) { \
        L *l = (L *)p; \
        WR_DROP_ENTER(DEEP, p, L##_drop) \
        if (RC) for (wr_len i = 0; i < l->len; i++) REL(l->data[i]); \
        wr_free(l->data, (size_t)l->cap * sizeof(T)); \
        wr_free(l, sizeof(L)); \
        WR_DROP_LEAVE(DEEP) \
    } \
    static void L##_set_cap(L *l, int64_t cap) { \
        size_t size = wr_bytes(cap, sizeof(T)); \
        l->data = (T *)wr_realloc(l->data, (size_t)l->cap * sizeof(T), size); \
        l->cap = (wr_len)cap; \
    } \
    static WR_NOINLINE void L##_grow(L *l) { L##_set_cap(l, l->cap < 4 ? 4 : (int64_t)l->cap * 2); } \
    static void L##_reserve(L *l, int64_t n) { if (n > l->cap) L##_set_cap(l, n); } \
    /* Room for n more; grows geometrically. */ \
    static void L##_room(L *l, wr_len n) { \
        if (l->cap - l->len < n) { \
            int64_t need = (int64_t)l->len + n, twice = (int64_t)l->cap * 2; \
            L##_set_cap(l, need > twice ? need : twice); \
        } \
    } \
    WR_INLINE void L##_push(L *l, T x) { /* takes x */ \
        if (WR_UNLIKELY(l->len == l->cap)) L##_grow(l); \
        l->data[l->len] = x; \
        l->len++; \
    } \
    WR_INLINE T L##_pop(L *l, wr_loc loc) { \
        if (WR_UNLIKELY(l->len == 0)) wr_panic("pop from empty list", loc); \
        return l->data[--l->len]; \
    } \
    static void L##_insert(L *l, int64_t i, T x) { /* takes x */ \
        wr_len k = wr_clamp(i, l->len); \
        if (l->len == l->cap) L##_grow(l); \
        memmove(l->data + k + 1, l->data + k, (size_t)(l->len - k) * sizeof(T)); \
        l->data[k] = x; \
        l->len++; \
    } \
    static T L##_remove_at(L *l, int64_t i, wr_loc loc) { \
        wr_len k = wr_idx(i, l->len, loc); \
        T x = l->data[k]; \
        memmove(l->data + k, l->data + k + 1, (size_t)(l->len - k - 1) * sizeof(T)); \
        l->len--; \
        return x; \
    } \
    static void L##_clear(L *l) { \
        if (!(RC)) { l->len = 0; return; } \
        /* Releasing may run __del__, which may use this list again. */ \
        T *data = l->data; \
        wr_len len = l->len, cap = l->cap; \
        l->data = NULL; \
        l->len = l->cap = 0; \
        for (wr_len i = 0; i < len; i++) REL(data[i]); \
        wr_free(data, (size_t)cap * sizeof(T)); \
    } \
    /* Appends n elements; src must stay valid when l grows. */ \
    WR_INLINE void L##_put(L *l, T const *src, wr_len n) { \
        if (n > 0) { \
            memcpy(l->data + l->len, src, (size_t)n * sizeof(T)); \
            if (RC) for (wr_len i = 0; i < n; i++) (void)RET(src[i]); \
            l->len += n; \
        } \
    } \
    static L *L##_of(T const *src, wr_len n) { \
        L *r = L##_new(n); \
        L##_put(r, src, n); \
        return r; \
    } \
    static L *L##_slice(const L *l, int64_t lo, int64_t hi) { \
        wr_len a = wr_clamp(lo, l->len), b = wr_clamp(hi, l->len); \
        return b > a ? L##_of(l->data + a, b - a) : L##_new(0); \
    } \
    static L *L##_copy(const L *l) { return L##_of(l->data, l->len); } \
    static L *L##_concat(const L *a, const L *b) { \
        L *r = L##_new((int64_t)a->len + b->len); \
        L##_put(r, a->data, a->len); \
        L##_put(r, b->data, b->len); \
        return r; \
    } \
    static void L##_extend(L *l, const L *o) { \
        wr_len n = o->len; \
        L##_room(l, n); \
        L##_put(l, o->data, n); \
    } \
    static L *L##_repeat(const L *l, int64_t n) { \
        int64_t total; \
        if (n <= 0 || l->len == 0) return L##_new(0); \
        if (__builtin_mul_overflow((int64_t)l->len, n, &total)) wr_panic("out of memory", 0); \
        L *r = L##_new(total); \
        if (l->len == 1) { \
            T x = l->data[0]; \
            for (wr_len i = 0; i < (wr_len)total; i++) r->data[i] = x; \
        } else { \
            for (wr_len at = 0; at < (wr_len)total; at += l->len) \
                memcpy(r->data + at, l->data, (size_t)l->len * sizeof(T)); \
        } \
        r->len = (wr_len)total; \
        if (RC) for (wr_len i = 0; i < r->len; i++) (void)RET(r->data[i]); \
        return r; \
    } \
    static void L##_reverse(L *l) { \
        for (wr_len i = 0, j = l->len - 1; i < j; i++, j--) { \
            T x = l->data[i]; l->data[i] = l->data[j]; l->data[j] = x; \
        } \
    } \
    WR_INLINE void L##_swap(L *l, int64_t i, int64_t j) { \
        T x = l->data[i]; l->data[i] = l->data[j]; l->data[j] = x; \
    }

/* Library functions that produce or read list[str]. */
#define WR_LIST_STR_FNS(L) \
    static L *L##_split(const wr_str *s, const wr_str *sep, wr_loc loc) { \
        if (sep->len == 0) wr_panic("empty separator", loc); \
        L *l = L##_new(0); \
        int64_t off = 0; \
        for (wr_str *x; (x = wr_str_split_next(s, sep, &off)) != NULL;) L##_push(l, x); \
        return l; \
    } \
    static L *L##_split_ws(const wr_str *s) { \
        L *l = L##_new(0); \
        int64_t off = 0; \
        for (wr_str *x; (x = wr_str_split_ws_next(s, &off)) != NULL;) L##_push(l, x); \
        return l; \
    } \
    static wr_str *L##_join(const wr_str *sep, const L *l) { return wr_str_join(sep, l->data, l->len); } \
    static L *L##_list_dir(const wr_str *path) { /* NULL on failure */ \
        wr_str *names = wr_list_dir_joined(path); \
        if (!names) return NULL; \
        L *l = L##_new(0); \
        int64_t off = 0; \
        for (wr_str *x; (x = wr_names_next(names, &off)) != NULL;) L##_push(l, x); \
        wr_str_release(names); \
        return l; \
    } \
    static L *L##_args(void) { \
        int64_t n = wr_arg_count(); \
        L *l = L##_new(n); \
        for (int64_t i = 0; i < n; i++) L##_push(l, wr_arg_at(i)); \
        return l; \
    }

/* The same for list[u8]. */
#define WR_LIST_BYTE_FNS(L) \
    static L *L##_read_bytes(const wr_str *path) { /* NULL on failure */ \
        wr_str *s = wr_load_file(path); \
        if (!s) return NULL; \
        L *l = L##_new(s->len); \
        if (s->len) memcpy(l->data, s->data, (size_t)s->len); \
        l->len = s->len; \
        wr_str_free(s); \
        return l; \
    } \
    static bool L##_write_bytes(const wr_str *path, const L *l, int64_t how) { \
        return wr_store_file(path, (const char *)l->data, l->len, how); \
    }

/* --------------------------------------------------------- dicts and sets */

/* Entries live in one array in insertion order; a removed entry has hash 0. The index is an open
 * addressing table (linear probing, no tombstones) of {hash, entry number + 1}. Up to WR_TABLE_SMALL
 * entries there is no index, a scan over the hashes is faster. Before `head` all entries are removed ones. */
typedef struct { uint32_t hash; uint32_t pos; } wr_slot;
static uint64_t wr_table_changes; /* counts only tables whose keys run code of the program */
#define WR_TABLE_SMALL 8

/* Hashes are 32 bits with good high bits, never 0. */
WR_INLINE uint32_t wr_mix(uint64_t x) {
    x ^= x >> 32;
    return (uint32_t)((x * 0x9E3779B97F4A7C15ull) >> 32) | 1u;
}
WR_INLINE uint32_t wr_hash_key_f64(double x) {
    union { double f; uint64_t u; } b;
    b.f = x + 0.0; /* -0.0 becomes 0.0 */
    return wr_mix(b.u ^ b.u >> 17);
}
WR_INLINE uint32_t wr_hash_key_str(const wr_str *s) {
    uint32_t h = s->hash;
    if (WR_UNLIKELY(h == 0)) h = wr_str_hash(s);
    return (h * 0x9E3779B1u) | 1u;
}
#define wr_hash_key_int(k) wr_mix((uint64_t)(k))
#define wr_key_eq(a, b) ((a) == (b))
/* NaN is found again, as a key that is the same object is in Python. */
#define wr_key_eq_float(a, b) ((a) == (b) || ((a) != (a) && (b) != (b)))

static WR_NOINLINE wr_len wr_table_room(wr_len want, uint32_t *shift) {
    uint32_t bits = 5;
    if (want <= WR_TABLE_SMALL) { *shift = 32; return WR_TABLE_SMALL; }
    while (bits < 32 && (((int64_t)5 << bits) >> 3) < want) bits++;
    if (bits > 31) wr_panic("out of memory", 0);
    *shift = 32 - bits;
    return (wr_len)(((int64_t)5 << bits) >> 3);
}
WR_INLINE size_t wr_index_bytes(uint32_t shift) { return ((size_t)1 << (32 - shift)) * sizeof(wr_slot); }

static void wr_index_put(wr_slot *idx, uint32_t shift, uint32_t hash, wr_len pos) {
    uint32_t mask = 0xFFFFFFFFu >> shift, i = hash >> shift;
    while (idx[i].pos) i = (i + 1) & mask;
    idx[i].hash = hash;
    idx[i].pos = (uint32_t)pos + 1;
}
static void wr_index_remove(wr_slot *idx, uint32_t shift, uint32_t hash, wr_len pos) {
    uint32_t mask = 0xFFFFFFFFu >> shift, i = hash >> shift;
    while (idx[i].pos != (uint32_t)pos + 1) i = (i + 1) & mask;
    /* Close the gap: move back every later entry whose home is not after the gap. */
    for (uint32_t j = (i + 1) & mask; idx[j].pos; j = (j + 1) & mask) {
        uint32_t home = idx[j].hash >> shift;
        if (((j - home) & mask) >= ((j - i) & mask)) {
            idx[i] = idx[j];
            i = j;
        }
    }
    idx[i].pos = 0;
}

#define WR_TABLE_STRUCT(D, E) \
    struct D { uint32_t rc; uint32_t shift; wr_len len; wr_len used; wr_len cap; wr_len last; wr_len head; E *ent; wr_slot *idx; };

/* D: struct name, E: entry struct {uint32_t hash; K key; ...}, HASH(k), EQ(a, b), RETK(k): retain a key
 * and return it, RCE: 1 when entries hold references, RETE/RELE(E *): retain/release a whole entry.
 * USER: 1 when HASH or EQ run code of the program that has side effects. Such code may raise, and it may
 * change the very table that is searched: every change is counted, and the search starts again after one. */
#define WR_TABLE_FNS(D, E, K, HASH, EQ, RETK, RELK, RCE, RETE, RELE, DEEP, USER) \
    static D *D##_new(void) { \
        D *d = (D *)wr_alloc(sizeof(D)); \
        d->rc = 1; \
        d->shift = 32; \
        d->len = d->used = d->cap = d->last = d->head = 0; \
        d->ent = NULL; \
        d->idx = NULL; \
        return d; \
    } \
    WR_INLINE void D##_free_storage(E *ent, wr_len used, wr_len cap, wr_slot *idx, uint32_t shift) { \
        if (RCE) for (wr_len i = 0; i < used; i++) if (ent[i].hash) RELE(&ent[i]); \
        wr_free(ent, (size_t)cap * sizeof(E)); \
        if (idx) wr_free(idx, wr_index_bytes(shift)); \
    } \
    static WR_HOT_NOINLINE void D##_drop(void *p) { \
        D *d = (D *)p; \
        WR_DROP_ENTER(DEEP, p, D##_drop) \
        D##_free_storage(d->ent, d->used, d->cap, d->idx, d->shift); \
        wr_free(d, sizeof(D)); \
        WR_DROP_LEAVE(DEEP) \
    } \
    /* Moves the live entries together and makes room for at least `want` of them. */ \
    static WR_NOINLINE void D##_resize(D *d, wr_len want) { \
        uint32_t shift; \
        wr_len cap = wr_table_room(want, &shift), n = 0; \
        if (USER) wr_table_changes++; \
        if (d->idx) wr_free(d->idx, wr_index_bytes(d->shift)); \
        if (d->len == d->used) { \
            d->ent = (E *)wr_realloc(d->ent, (size_t)d->cap * sizeof(E), wr_bytes(cap, sizeof(E))); \
        } else { \
            E *ent = (E *)wr_alloc(wr_bytes(cap, sizeof(E))); \
            for (wr_len i = 0; i < d->used; i++) if (d->ent[i].hash) ent[n++] = d->ent[i]; \
            wr_free(d->ent, (size_t)d->cap * sizeof(E)); \
            d->ent = ent; \
            d->used = n; \
            d->head = 0; \
        } \
        d->cap = cap; \
        d->shift = shift; \
        d->idx = NULL; \
        if (shift < 32) { \
            d->idx = (wr_slot *)wr_alloc(wr_index_bytes(shift)); \
            memset(d->idx, 0, wr_index_bytes(shift)); \
            for (wr_len i = 0; i < d->used; i++) wr_index_put(d->idx, shift, d->ent[i].hash, i); \
        } \
    } \
    /* Is entry i the one? 1 yes, 0 no, -1 the table has changed. */ \
    static int D##_same(D *d, wr_len i, K k) { \
        uint64_t before = wr_table_changes; \
        K own = RETK(d->ent[i].key); \
        bool same = EQ(own, k); \
        RELK(own); \
        return wr_table_changes != before ? -1 : same; \
    } \
    static WR_NOINLINE wr_len D##_find_user(D *d, K k, uint32_t h) { \
    again: \
        if (wr_err) return -1; \
        for (uint32_t i = d->idx ? h >> d->shift : 0;; i = d->idx ? (i + 1) & (0xFFFFFFFFu >> d->shift) : i + 1) { \
            wr_len at = d->idx ? (wr_len)d->idx[i].pos - 1 : (wr_len)i < d->used ? (wr_len)i : -1; \
            if (at < 0) return -1; \
            if (d->ent[at].hash != h) continue; \
            int same = D##_same(d, at, k); \
            if (same < 0 || wr_err) goto again; \
            if (same) return d->last = at; \
        } \
    } \
    /* Entry number of a key or -1, also after an error. */ \
    static wr_len D##_find(D *d, K k, uint32_t h) { \
        if (USER) return D##_find_user(d, k, h); \
        if (!d->idx) { \
            for (wr_len i = 0; i < d->used; i++) \
                if (d->ent[i].hash == h && EQ(d->ent[i].key, k)) { d->last = i; return i; } \
            return -1; \
        } \
        for (uint32_t i = h >> d->shift;; i = (i + 1) & (0xFFFFFFFFu >> d->shift)) { \
            wr_slot s = d->idx[i]; \
            if (!s.pos) return -1; \
            if (s.hash == h && EQ(d->ent[s.pos - 1].key, k)) return d->last = (wr_len)s.pos - 1; \
        } \
    } \
    /* Like find, but first tries the entry of the previous lookup: `d[k] = d.get(k) + 1`. */ \
    WR_INLINE wr_len D##_refind(D *d, K k, uint32_t h) { \
        wr_len i = d->last; \
        if (!(USER) && i < d->used && d->ent[i].hash == h && EQ(d->ent[i].key, k)) return i; \
        return D##_find(d, k, h); \
    } \
    /* New entry for a key that is not in the table; takes the key. */ \
    WR_INLINE E *D##_add_new(D *d, K k, uint32_t h) { \
        if (WR_UNLIKELY(d->used == d->cap)) D##_resize(d, d->len + d->len / 2 + 1); \
        if (USER) wr_table_changes++; \
        wr_len i = d->used++; \
        E *e = &d->ent[i]; \
        e->hash = h; \
        e->key = k; \
        d->len++; \
        d->last = i; \
        if (d->idx) wr_index_put(d->idx, d->shift, h, i); \
        return e; \
    } \
    WR_INLINE bool D##_has(D *d, K k) { return d->len != 0 && D##_find(d, k, HASH(k)) >= 0; } \
    static bool D##_remove(D *d, K k) { \
        uint32_t h; \
        wr_len i; \
        if (d->len == 0) return false; \
        h = HASH(k); \
        i = D##_refind(d, k, h); \
        if (i < 0) return false; \
        if (USER) wr_table_changes++; \
        E e = d->ent[i]; \
        d->ent[i].hash = 0; \
        d->len--; \
        if (d->idx) wr_index_remove(d->idx, d->shift, h, i); \
        while (d->used > 0 && d->ent[d->used - 1].hash == 0) d->used--; \
        if (d->len == 0) d->head = 0; \
        else while (d->ent[d->head].hash == 0) d->head++; \
        RELE(&e); \
        return true; \
    } \
    static void D##_clear(D *d) { \
        if (USER) wr_table_changes++; \
        E *ent = d->ent; \
        wr_slot *idx = d->idx; \
        wr_len used = d->used, cap = d->cap; \
        uint32_t shift = d->shift; \
        d->ent = NULL; \
        d->idx = NULL; \
        d->len = d->used = d->cap = d->last = d->head = 0; \
        d->shift = 32; \
        D##_free_storage(ent, used, cap, idx, shift); \
    } \
    static D *D##_copy(D *d) { \
        D *r = D##_new(); \
        if (d->len) { \
            D##_resize(r, d->len); \
            for (wr_len i = 0; i < d->used; i++) { \
                if (!d->ent[i].hash) continue; \
                E *e = &r->ent[r->used]; \
                *e = d->ent[i]; \
                RETE(e); \
                if (r->idx) wr_index_put(r->idx, r->shift, e->hash, r->used); \
                r->used++; \
            } \
            r->len = r->used; \
        } \
        return r; \
    } \
    WR_INLINE int64_t D##_next(const D *d, int64_t pos) { \
        for (; pos < d->used; pos++) { \
            if (d->ent[pos].hash) return pos; \
            if (pos < d->head) pos = d->head - 1; \
        } \
        return -1; \
    } \
    WR_INLINE E *D##_entry(const D *d, int64_t pos, wr_loc loc) { \
        if (WR_UNLIKELY((uint64_t)pos >= (uint64_t)d->used || !d->ent[pos].hash)) \
            wr_panic("collection changed during iteration", loc); \
        return &d->ent[pos]; \
    }

#define WR_SET_FNS(D, E, K, HASH, RETK, USER) \
    static void D##_add(D *d, K k) { \
        uint32_t h = HASH(k); \
        if (D##_find(d, k, h) < 0 && !((USER) && wr_err)) D##_add_new(d, RETK(k), h); \
    }

/* V: value type, VRC/RELV: as for lists, BADKEY(k, loc): panics "key not found". */
#define WR_DICT_FNS(D, E, K, V, HASH, RETK, VRC, RELV, BADKEY, USER) \
    static void D##_set(D *d, K k, V v) { /* takes v */ \
        uint32_t h = HASH(k); \
        wr_len i = D##_refind(d, k, h); \
        if (i >= 0) { \
            V old = d->ent[i].val; \
            d->ent[i].val = v; \
            if (VRC) RELV(old); \
            return; \
        } \
        if ((USER) && wr_err) { \
            if (VRC) RELV(v); \
            return; \
        } \
        D##_add_new(d, RETK(k), h)->val = v; \
    } \
    WR_INLINE V *D##_ptr(D *d, K k) { /* NULL when missing */ \
        if (d->len == 0) return NULL; \
        wr_len i = D##_find(d, k, HASH(k)); \
        return i < 0 ? NULL : &d->ent[i].val; \
    } \
    WR_INLINE V *D##_at(D *d, K k, wr_loc loc) { \
        V *p = D##_ptr(d, k); \
        if (WR_UNLIKELY(!p)) BADKEY(k, loc); \
        return p; \
    }

_Noreturn static WR_NOINLINE void wr_panic_key_text(const char *text, wr_len len, wr_loc loc) {
    static const char head[] = "key not found: ";
    char *msg = (char *)wr_alloc(sizeof(head) + (size_t)len);
    memcpy(msg, head, sizeof(head) - 1);
    memcpy(msg + sizeof(head) - 1, text, (size_t)len);
    msg[sizeof(head) - 1 + (size_t)len] = 0;
    wr_panic(msg, loc);
}
#define wr_badkey_str(k, loc) wr_panic_key_text((k)->data, (k)->len, loc)
#define wr_badkey_bool(k, loc) wr_panic((k) ? "key not found: true" : "key not found: false", loc)
#define wr_badkey_other(k, loc) wr_panic("key not found", loc)
_Noreturn static WR_NOINLINE void wr_badkey_i64(int64_t k, wr_loc loc) {
    char b[WR_INT_BUF];
    wr_panic_key_text(b, wr_fmt_i64(b, k), loc);
}
_Noreturn static WR_NOINLINE void wr_badkey_u64(uint64_t k, wr_loc loc) {
    char b[WR_INT_BUF];
    wr_panic_key_text(b, wr_fmt_u64(b, k), loc);
}
_Noreturn static WR_NOINLINE void wr_badkey_f64(double k, wr_loc loc) {
    char b[WR_FLOAT_BUF];
    wr_panic_key_text(b, wr_fmt_f64(b, k), loc);
}
_Noreturn static WR_NOINLINE void wr_badkey_f32(float k, wr_loc loc) {
    char b[WR_FLOAT_BUF];
    wr_panic_key_text(b, wr_fmt_f32(b, k), loc);
}

/* ------------------------------------------------------ host interface */

#define WR_STRINGIFY2(x) #x
#define WR_STRINGIFY(x) WR_STRINGIFY2(x)
/* Declares a function under a private C name, so it cannot clash with system headers. */
#define WR_SYMBOL(name) __asm__(WR_STRINGIFY(__USER_LABEL_PREFIX__) name)

/* Not visible outside a library; on Windows nothing is unless it is exported. */
#if defined(_WIN32)
#define WR_HIDDEN
#else
#define WR_HIDDEN __attribute__((visibility("hidden")))
#endif

#if defined(WR_WASM)
#define WR_EXPORT(name) __attribute__((export_name(name), used))
#define WR_IMPORT(name) __attribute__((import_module("env"), import_name(name)))
#elif defined(_WIN32)
#define WR_EXPORT(name) __declspec(dllexport) __attribute__((used))
#else
#define WR_EXPORT(name) __attribute__((visibility("default"), used))
#endif

#if !defined(WR_WASM)
/* Text printed by foreign C code must appear in order with our own. */
extern int wr_c_fflush(void *) WR_SYMBOL("fflush");
static void wr_flush_stdio(void) { wr_c_fflush(NULL); }
#endif

#if defined(WR_WASM)
WR_EXPORT("wr_buf_alloc") uint8_t *wr_buf_alloc(int32_t n) { return (uint8_t *)wr_alloc((size_t)n + 1); }
WR_EXPORT("wr_buf_free") void wr_buf_free(uint8_t *p, int32_t n) { wr_free(p, (size_t)n + 1); }
WR_EXPORT("wr_str_make") wr_str *wr_str_make(uint8_t *p, int32_t n) {
    wr_str *s = wr_str_from_bytes((const char *)p, n);
    wr_buf_free(p, n);
    return s;
}
WR_EXPORT("wr_str_drop") void wr_str_drop(wr_str *s) { wr_str_release(s); }
WR_EXPORT("wr_closure_drop") void wr_closure_drop(wr_closure *c) { wr_closure_release(c); }
#endif

#endif /* WEAR_OBJ_H */
