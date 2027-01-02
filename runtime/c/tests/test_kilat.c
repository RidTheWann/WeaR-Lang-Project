/* Compares the containers of kilat.c with the macros of wear_obj.h.
 *
 * There are two worlds: everything in world 0 is done with the macros, in world 1 with the functions. Both start with
 * equal objects and get the same random operations. After each step the contents, their order, the capacities, the
 * counts of all references, and the order in which objects ended and code of the program ran must be equal.
 *
 *   test_kilat [rounds]    exit status 0 when all checks pass; uses the directory given in WR_TEST_TMP (default ".")
 */
#include "../wear_rt.h"
#include "../wear_obj.h"
#include "../kilat.h"

static wr_program test_program;
#define wrk_program ((const wr_program *)&test_program)
#define WRK_NO_MAIN 1
#include "../kilat.c"

#if defined(WRK_WINDOWS)
#define inline
#include "../_host_native.c" /* starts another program */
#undef inline
#else
#include <sys/wait.h>
#define wr_os_rmdir(path) (rmdir((path)->data) == 0)
#endif

static int checks, failures;
static int64_t step; /* of the test that runs now */

static void put(const char *s) { wr_write(1, s, (wr_len)strlen(s)); }

static void fail(const char *test, int line, const char *what) {
    if (failures++ == 20) wr_exit(1);
    put("FAILED ");
    put(test);
    put(" line ");
    wr_write_i64(1, line);
    put(", step ");
    wr_write_i64(1, step);
    put(": ");
    put(what);
    put("\n");
}
#define CHECK_IN(test, c) do { checks++; if (!(c)) fail(test, __LINE__, #c); } while (0)
#define CHECK(c) CHECK_IN(__func__, c)

/* xorshift, the same sequence everywhere */
static uint64_t next_random(uint64_t *s) {
    *s ^= *s << 13;
    *s ^= *s >> 7;
    *s ^= *s << 17;
    return *s;
}
static uint64_t seed = 88172645463325252ull;
static uint64_t rnd(void) { return next_random(&seed); }
static int64_t below(int64_t n) { return (int64_t)(rnd() % (uint64_t)n); }

/* ----------------------------------------------------------------- the worlds */

/* What happened in each world that the other one must repeat in the same order. */
static struct { int64_t *at; size_t len, cap; } notes[2];

static void note(int w, int64_t x) {
    if (notes[w].len == notes[w].cap) {
        notes[w].cap = notes[w].cap * 2 + 1024;
        notes[w].at = (int64_t *)realloc(notes[w].at, notes[w].cap * sizeof(int64_t));
    }
    notes[w].at[notes[w].len++] = x;
}
/* Compares the notes since the last call. */
static bool same_notes(void) {
    bool ok = notes[0].len == notes[1].len &&
              (!notes[0].len || !memcmp(notes[0].at, notes[1].at, notes[0].len * sizeof(int64_t)));
    notes[0].len = notes[1].len = 0;
    return ok;
}

/* An object whose end is noted. */
typedef struct Obj { wr_obj h; int64_t id; int w; } Obj;
/* Code of the program that runs when an object ends. */
static void (*on_end)(int w, int64_t id);

static WR_HOT_NOINLINE void Obj_drop(void *p) {
    Obj *o = (Obj *)p;
    int w = o->w;
    int64_t id = o->id;
    note(w, id);
    wr_free(o, sizeof(Obj));
    if (on_end) on_end(w, id);
}
static Obj *Obj_retain(Obj *o) {
    if (o) o->h.rc++;
    return o;
}
static void Obj_release(Obj *o) {
    if (o && --o->h.rc == 0) Obj_drop(o);
}
/* Names for the macros, which declare several variables at once. */
typedef wr_str *Text;
typedef Obj *Ref;
static void obj_end(void *p) { Obj_drop(p); }
static Obj *obj_new(int w, int64_t id) {
    Obj *o = (Obj *)wr_alloc(sizeof(Obj));
    *o = (Obj){.h = {.rc = 1}, .id = id, .w = w};
    return o;
}
static void str_end(void *p) { wr_str_free((wr_str *)p); }

/* Every value of a test comes from here. Each object has an owner here; when its place gets another one, it ends with
 * the last container it is in. */
enum { POOL = 48 };
static Obj *objs[2][POOL];
static wr_str *strs[2][POOL];
WR_LIT(lit_a, 1, 1, "a");
WR_LIT(lit_long, 26, 26, "a text that is never freed");

static void renew(int k) {
    static int64_t ids;
    char text[64];
    uint64_t r = rnd();
    for (int w = 0; w < 2; w++) {
        Obj *old = objs[w][k];
        wr_str *was = strs[w][k];
        objs[w][k] = obj_new(w, ids);
        Obj_release(old);
        /* All lengths up to 60 bytes, many with the same beginning and the same end. */
        int n = (int)(r % 61);
        memset(text, 'x', sizeof text);
        if (n) text[(r >> 8) % (unsigned)n] = (char)('a' + (r >> 20) % 20);
        strs[w][k] = r % 17 == 0 ? lit_a : r % 17 == 1 ? lit_long : wr_str_new(text, n);
        wr_str_release(was);
    }
    ids++;
}

static Obj *obj_of(int w, uint64_t r) { return r % 13 ? Obj_retain(objs[w][r % POOL]) : NULL; }
static wr_str *str_of(int w, uint64_t r) { return wr_str_retain(strs[w][r % POOL]); }
static wr_str *ostr_of(int w, uint64_t r) { return r % 13 ? str_of(w, r) : NULL; }

static bool obj_same(const Obj *a, const Obj *b) {
    return a && b ? a->w == 0 && b->w == 1 && a->id == b->id && a->h.rc == b->h.rc : !a && !b;
}
static bool str_same(const wr_str *a, const wr_str *b) {
    return a && b ? a->len == b->len && !memcmp(a->data, b->data, (size_t)a->len) && a->rc == b->rc : !a && !b;
}
static bool pools_same(void) {
    for (int k = 0; k < POOL; k++)
        if (!obj_same(objs[0][k], objs[1][k]) || !str_same(strs[0][k], strs[1][k])) return false;
    return lit_a->rc == WR_IMMORTAL && lit_long->rc == WR_IMMORTAL;
}

/* Values without references */
static int64_t i64_of(int w, uint64_t r) {
    return (void)w, r % 5 ? (int64_t)(r % 400) - 200 : (int64_t)(r * 0x9E3779B97F4A7C15ull);
}
static uint8_t u8_of(int w, uint64_t r) { return (void)w, (uint8_t)r; }
static int16_t i16_of(int w, uint64_t r) { return (void)w, (int16_t)r; }
static float f32_of(int w, uint64_t r) { return (void)w, (float)(r % 1000) / 8; }
typedef struct { int32_t a; int32_t b; int32_t c; } Triple; /* 12 bytes */
static Triple triple_of(int w, uint64_t r) { return (void)w, (Triple){(int32_t)r, (int32_t)(r >> 9), 7}; }
typedef struct { int64_t a[13]; } Big;
static Big big_of(int w, uint64_t r) {
    Big b;
    (void)w;
    for (int i = 0; i < 13; i++) b.a[i] = (int64_t)(r >> i);
    return b;
}
#define num_same(a, b) ((a) == (b))
#define bits_same(a, b) (!memcmp(&(a), &(b), sizeof(a)))

/* A struct with references */
typedef struct { wr_str *s; int64_t n; Obj *o; } Parts;
static Parts parts_of(int w, uint64_t r) { return (Parts){ostr_of(w, r), (int64_t)r, obj_of(w, r >> 8)}; }
static Parts Parts_retain(Parts p) {
    wr_str_oretain(p.s);
    Obj_retain(p.o);
    return p;
}
static void Parts_release(Parts p) {
    wr_str_release(p.s);
    Obj_release(p.o);
}
static void parts_retain(void *p) { Parts_retain(*(Parts *)p); }
static void parts_release(void *p) { Parts_release(*(Parts *)p); }
static bool parts_same(Parts a, Parts b) { return str_same(a.s, b.s) && a.n == b.n && obj_same(a.o, b.o); }

/* ------------------------------------------------------------------------ lists */

enum { LISTS = 4, LIST_MOST = 6000 };

/* Everything of one element type. Operations that generated code does without a call are written out here. */
#define LIST_TEST(N, T, RC, RET, REL, KIND, RETAIN, RELEASE, MAKE, SAME) \
    typedef struct L_##N L_##N; \
    WR_LIST_STRUCT(L_##N, T) \
    WR_LIST_FNS(L_##N, T, RC, RET, REL, 0) \
    static const wrk_elem elem_##N = {sizeof(T), KIND, 0, RETAIN, RELEASE}; \
    static L_##N *m_##N[LISTS]; \
    static wrk_list *k_##N[LISTS]; \
    static void push_##N(int w, int i, uint64_t r) { \
        T x = MAKE(w, r); \
        wrk_list *l = k_##N[i]; \
        if (!w) { \
            L_##N##_push(m_##N[i], x); \
            return; \
        } \
        if (l->len == l->cap) wrk_list_grow(l, sizeof(T)); \
        memcpy(l->data + (size_t)l->len++ * sizeof(T), &x, sizeof(T)); \
    } \
    static void clear_##N(int w, int i) { \
        if (w) wrk_list_clear(k_##N[i], &elem_##N); \
        else L_##N##_clear(m_##N[i]); \
    } \
    static void set_##N(int i, L_##N *m, wrk_list *k) { \
        L_##N *old = m_##N[i]; \
        wrk_list *was = k_##N[i]; \
        m_##N[i] = m; \
        k_##N[i] = k; \
        if (old) L_##N##_drop(old); \
        if (was) wrk_list_drop(was, &elem_##N); \
    } \
    /* __del__ of an object that was in a list changes the lists */ \
    static void end_##N(int w, int64_t id) { \
        static bool inside[2]; \
        int i = (int)(id % LISTS); \
        if (inside[w]) return; \
        inside[w] = true; \
        switch (id / LISTS % 5) { \
        case 0: push_##N(w, i, (uint64_t)id * 7); break; \
        case 1: clear_##N(w, i); break; \
        case 2: note(w, w ? k_##N[i]->len : m_##N[i]->len); break; \
        } \
        inside[w] = false; \
    } \
    static bool same_##N(void) { \
        for (int i = 0; i < LISTS; i++) { \
            const L_##N *m = m_##N[i]; \
            const wrk_list *k = k_##N[i]; \
            if (m->len != k->len || m->cap != k->cap || m->rc != k->rc || !m->data != !k->data) return false; \
            for (wr_len j = 0; j < m->len; j++) { \
                T x; \
                memcpy(&x, k->data + (size_t)j * sizeof(T), sizeof(T)); \
                if (!SAME(m->data[j], x)) return false; \
            } \
        } \
        return same_notes() && pools_same(); \
    } \
    static void test_list_##N(int64_t rounds) { \
        for (int i = 0; i < LISTS; i++) set_##N(i, L_##N##_new(i), wrk_list_new(i, sizeof(T))); \
        for (step = 0; step < rounds; step++) { \
            int i = (int)below(LISTS), j = (int)below(LISTS); \
            uint64_t r = rnd(); \
            L_##N *m = m_##N[i], *o = m_##N[j]; \
            wrk_list *k = k_##N[i], *p = k_##N[j]; \
            int64_t a = below(2 * m->len + 9) - m->len - 4, b = below(2 * m->len + 9) - m->len - 4; \
            int op = (int)below(24); \
            if (m->len > LIST_MOST && op != 8) op = 9; \
            if (RC && below(3) == 0) renew((int)below(POOL)); \
            on_end = RC && below(2) ? end_##N : NULL; \
            switch (op) { \
            case 6: \
                if (m->len) { \
                    T x = L_##N##_pop(m, 0), y; \
                    memcpy(&y, k->data + (size_t)--k->len * sizeof(T), sizeof(T)); \
                    CHECK(SAME(x, y)); \
                    if (RC) { REL(x); REL(y); } \
                } \
                break; \
            case 7: { \
                L_##N##_insert(m, a, MAKE(0, r)); \
                T x = MAKE(1, r); \
                memcpy(wrk_list_insert(k, a, sizeof(T)), &x, sizeof(T)); \
                break; \
            } \
            case 8: \
                if (m->len) { \
                    int64_t at = (int64_t)((uint64_t)a % (uint64_t)m->len); \
                    T x = L_##N##_remove_at(m, at, 0), y; \
                    memcpy(&y, k->data + (size_t)at * sizeof(T), sizeof(T)); \
                    wrk_list_cut(k, at, sizeof(T)); \
                    CHECK(SAME(x, y)); \
                    if (RC) { REL(x); REL(y); } \
                } \
                break; \
            case 9: \
                clear_##N(0, i); \
                clear_##N(1, i); \
                break; \
            case 10: case 11: set_##N(j, L_##N##_slice(m, a, b), wrk_list_slice(k, a, b, &elem_##N)); break; \
            case 12: set_##N(j, L_##N##_copy(m), wrk_list_copy(k, &elem_##N)); break; \
            case 13: set_##N((int)below(LISTS), L_##N##_concat(m, o), wrk_list_concat(k, p, &elem_##N)); break; \
            case 14: case 15: \
                L_##N##_extend(m, o); \
                wrk_list_extend(k, p, &elem_##N); \
                break; \
            case 16: { \
                int64_t n = below(m->len < 40 ? 60 : 4) - 1; \
                set_##N(j, L_##N##_repeat(m, n), wrk_list_repeat(k, n, &elem_##N)); \
                break; \
            } \
            case 17: \
                L_##N##_reverse(m); \
                wrk_list_reverse(k, sizeof(T)); \
                break; \
            case 18: \
                if (m->len) { \
                    int64_t x = below(m->len), y = below(m->len); \
                    L_##N##_swap(m, x, y); \
                    wrk_list_swap(k, x, y, sizeof(T)); \
                } \
                break; \
            case 19: { \
                int64_t n = below(200); \
                L_##N##_reserve(m, n); \
                wrk_list_reserve(k, n, sizeof(T)); \
                break; \
            } \
            case 20: { \
                int64_t n = below(4); \
                set_##N(i, L_##N##_new(n), wrk_list_new(n, sizeof(T))); \
                break; \
            } \
            case 21: { \
                T x[3], y[3]; \
                for (int n = 0; n < 3; n++) { \
                    x[n] = MAKE(0, r >> n); \
                    y[n] = MAKE(1, r >> n); \
                } \
                set_##N(i, L_##N##_of(x, 3), wrk_list_of(y, 3, &elem_##N)); \
                for (int n = 0; n < 3; n++) if (RC) { REL(x[n]); REL(y[n]); } \
                break; \
            } \
            default: \
                push_##N(0, i, r); \
                push_##N(1, i, r); \
            } \
            on_end = NULL; \
            CHECK(same_##N()); \
        } \
        for (int i = 0; i < LISTS; i++) set_##N(i, NULL, NULL); \
        CHECK(same_notes()); \
    }

LIST_TEST(int, int64_t, 0, wr_ret_none, wr_rel_none, WRK_PLAIN, NULL, NULL, i64_of, num_same)
LIST_TEST(byte, uint8_t, 0, wr_ret_none, wr_rel_none, WRK_PLAIN, NULL, NULL, u8_of, num_same)
LIST_TEST(short, int16_t, 0, wr_ret_none, wr_rel_none, WRK_PLAIN, NULL, NULL, i16_of, num_same)
LIST_TEST(float, float, 0, wr_ret_none, wr_rel_none, WRK_PLAIN, NULL, NULL, f32_of, num_same)
LIST_TEST(triple, Triple, 0, wr_ret_none, wr_rel_none, WRK_PLAIN, NULL, NULL, triple_of, bits_same)
LIST_TEST(big, Big, 0, wr_ret_none, wr_rel_none, WRK_PLAIN, NULL, NULL, big_of, bits_same)
LIST_TEST(str, Text, 1, wr_str_oretain, wr_str_release, WRK_FIXED, NULL, str_end, ostr_of, str_same)
LIST_TEST(obj, Ref, 1, Obj_retain, Obj_release, WRK_REF, NULL, obj_end, obj_of, obj_same)
LIST_TEST(parts, Parts, 1, Parts_retain, Parts_release, WRK_PARTS, parts_retain, parts_release, parts_of, parts_same)

/* ------------------------------------------------------------------------- keys */

/* Few different ones, so that they meet again, and some whose hashes have the same high bits. */
static int64_t key_i(int w, uint64_t r) { return (void)w, r % 7 ? (int64_t)(r % 300) : (int64_t)(r << 40); }
static double key_f(int w, uint64_t r) {
    static const double some[] = {0.0, -0.0, 1.5, 1e300, -1e-300};
    (void)w;
    if (r % 9 == 0) return some[r / 9 % 5];
    if (r % 9 == 1) return r & 64 ? __builtin_nan("") : -__builtin_nan("1");
    return (double)(r % 300) / 4;
}
static wr_str *key_s(int w, uint64_t r) { return str_of(w, r); }
static bool float_same(double a, double b) { return !memcmp(&a, &b, 8); }

/* A tuple: its parts are compared, which has no effects. */
typedef struct { int32_t n; wr_str *s; } Tuple;
static Tuple key_tuple(int w, uint64_t r) { return (Tuple){(int32_t)(r >> 32) % 3, str_of(w, r)}; }
static int64_t tuple_hash(const void *k) {
    const Tuple *t = (const Tuple *)k;
    return wr_hash_combine(wr_hash_i64(t->n), wr_hash_i64(wr_str_hash(t->s)));
}
static bool tuple_eq(const void *a, const void *b) {
    const Tuple *x = (const Tuple *)a, *y = (const Tuple *)b;
    return x->n == y->n && wr_str_eq(x->s, y->s);
}
static Tuple Tuple_retain(Tuple t) { return wr_str_retain(t.s), t; }
static void Tuple_release(Tuple t) { wr_str_release(t.s); }
static void tuple_retain(void *t) { Tuple_retain(*(Tuple *)t); }
static void tuple_release(void *t) { Tuple_release(*(Tuple *)t); }
static bool tuple_same(Tuple a, Tuple b) { return a.n == b.n && str_same(a.s, b.s); }

/* Two small numbers: a key whose alignment is less than 8, with many equal hashes. */
typedef struct { int32_t a, b; } Point;
static Point key_point(int w, uint64_t r) { return (void)w, (Point){(int32_t)(r % 20), (int32_t)(r / 20 % 20)}; }
static int64_t point_hash(const void *k) { return ((const Point *)k)->a; }
static bool point_eq(const void *a, const void *b) { return !memcmp(a, b, sizeof(Point)); }

/* Objects with __hash__ and __eq__ that run code of the program: it may raise an error and change the table. */
static Obj *key_obj(int w, uint64_t r) { return Obj_retain(objs[w][r % POOL]); }
static wr_obj an_error = {.rc = 1};
static void (*on_key)(int w, uint64_t r);
static uint64_t key_random[2];
static bool key_inside[2];

static void key_code(int w, int64_t what) {
    note(w, what);
    if (!on_key || key_inside[w]) return;
    uint64_t r = next_random(&key_random[w]);
    if (r % 11 == 0) {
        key_inside[w] = true;
        on_key(w, r / 11);
        key_inside[w] = false;
    } else if (r % 53 == 1) {
        wr_err = &an_error;
    }
}
static int64_t user_hash(const void *k) {
    const Obj *o = *(Obj *const *)k;
    int64_t h = o->id % 11; /* many are equal */
    key_code(o->w, -1 - o->id);
    return h;
}
static bool user_eq(const void *a, const void *b) {
    const Obj *x = *(Obj *const *)a, *y = *(Obj *const *)b;
    int w = x->w;
    bool same = x->id % 30 == y->id % 30; /* also different objects can be equal */
    note(w, x->id);
    note(w, x->h.rc);
    key_code(w, y->id);
    return same;
}
#define OBJ_HASH(k) wr_mix((uint64_t)user_hash(&(k)))
static bool obj_eq(Obj *a, Obj *b) { return user_eq(&a, &b); }

/* The error that the last operation in a world left, which is taken away: there is only one place for it. */
static void note_error(int w) {
    note(w, wr_err != NULL);
    wr_err = NULL;
}

/* ------------------------------------------------------------------ dicts and sets */

enum { TABLES = 3, TABLE_MOST = 900 };

/* The parts of a test that dicts and sets share. S: how keys are passed, PASS(k): a key as argument. ASSIGN(w, i, r)
 * puts something into a table. VSAME compares the values of two entries. */
#define TABLE_TEST(N, S, K, E, HASH, EQ, RETK, RELK, RCE, RETE, RELE, PASS, KMAKE, KSAME, VSAME, VAL, MISSING, USER, \
                   KRETAIN, KRELEASE, KHASH, KEQ) \
    WR_TABLE_STRUCT(D_##N, E) \
    WR_TABLE_FNS(D_##N, E, K, HASH, EQ, RETK, RELK, RCE, RETE, RELE, 0, USER) \
    static void ent_retain_##N(void *p) { E *x = (E *)p; RETE(x); (void)x; } \
    static void ent_release_##N(void *p) { E *x = (E *)p; RELE(x); (void)x; } \
    static const wrk_entry entry_##N = { \
        sizeof(E), VAL, 0, USER, MISSING, RCE ? ent_retain_##N : NULL, RCE ? ent_release_##N : NULL, \
        KRETAIN, KRELEASE, KHASH, KEQ}; \
    _Static_assert(offsetof(E, key) == 8 && sizeof(E) % 8 == 0, "layout of an entry"); \
    static D_##N *m_##N[TABLES]; \
    static wrk_table *k_##N[TABLES]; \
    static void assign_##N(int w, int i, uint64_t r); \
    static void remove_##N(int w, int i, uint64_t r) { \
        K k = KMAKE(w, r); \
        note(w, w ? wrk_remove_##S(k_##N[i], PASS(k), &entry_##N) : D_##N##_remove(m_##N[i], k)); \
        if (RCE) RELK(k); \
    } \
    static void clear_##N(int w, int i) { \
        if (w) wrk_table_clear(k_##N[i], &entry_##N); \
        else D_##N##_clear(m_##N[i]); \
    } \
    static void set_##N(int i, D_##N *m, wrk_table *k) { \
        D_##N *old = m_##N[i]; \
        wrk_table *was = k_##N[i]; \
        m_##N[i] = m; \
        k_##N[i] = k; \
        if (old) D_##N##_drop(old); \
        note_error(0); \
        if (was) wrk_table_drop(was, &entry_##N); \
        note_error(1); \
    } \
    /* Code of the program that changes the tables while one of them is used */ \
    static void change_##N(int w, uint64_t r) { \
        int i = (int)(r % TABLES); \
        r /= TABLES; \
        switch (r % 7) { \
        case 0: case 1: assign_##N(w, i, r >> 4); break; \
        case 2: case 3: remove_##N(w, i, r >> 4); break; \
        case 4: if (r % 5 == 0) clear_##N(w, i); break; \
        case 5: note(w, w ? k_##N[i]->len : m_##N[i]->len); break; \
        case 6: \
            if (w) wrk_table_resize(k_##N[i], k_##N[i]->len + 20, &entry_##N); \
            else D_##N##_resize(m_##N[i], m_##N[i]->len + 20); \
            break; \
        } \
    } \
    static void end_##N(int w, int64_t id) { \
        static bool inside[2]; \
        if (inside[w]) return; \
        inside[w] = true; \
        change_##N(w, (uint64_t)id * 0x9E3779B97F4A7C15ull >> 8); \
        inside[w] = false; \
    } \
    static bool same_##N(void) { \
        for (int i = 0; i < TABLES; i++) { \
            const D_##N *m = m_##N[i]; \
            const wrk_table *k = k_##N[i]; \
            if (m->len != k->len || m->used != k->used || m->cap != k->cap || m->last != k->last || m->head != k->head || \
                m->shift != k->shift || m->rc != k->rc || !m->ent != !k->ent || !m->idx != !k->idx) \
                return false; \
            for (wr_len j = 0; j < m->used; j++) { \
                const E *x = &m->ent[j], *y = (const E *)(const void *)(k->ent + (size_t)j * sizeof(E)); \
                if (x->hash != y->hash) return false; \
                if (!x->hash) continue; \
                if (!KSAME(x->key, y->key) || !VSAME(x, y)) return false; \
                if (!k->idx) continue; \
                uint32_t at = x->hash >> k->shift; \
                while (k->idx[at].pos && k->idx[at].pos != (uint32_t)j + 1) at = (at + 1) & (0xFFFFFFFFu >> k->shift); \
                if (k->idx[at].pos != (uint32_t)j + 1 || k->idx[at].hash != x->hash) return false; \
            } \
        } \
        return same_notes() && pools_same(); \
    } \
    static void walk_##N(int i) { \
        const D_##N *m = m_##N[i]; \
        const wrk_table *k = k_##N[i]; \
        int64_t a = 0, b = 0; \
        for (;; a++, b++) { \
            a = D_##N##_next(m, a); \
            b = wrk_table_next(k, b, &entry_##N); \
            CHECK(a == b); \
            if (a < 0 || a != b) return; \
            const E *x = D_##N##_entry(m, a, 0), *y = (const E *)wrk_table_at(k, b, &entry_##N, 0); \
            CHECK(KSAME(x->key, y->key) && VSAME(x, y)); \
        } \
    } \
    static void look_##N(int i, uint64_t r); \
    static void test_table_##N(int64_t rounds) { \
        int64_t most = TABLE_MOST; \
        for (int i = 0; i < TABLES; i++) set_##N(i, D_##N##_new(), wrk_table_new()); \
        for (step = 0; step < rounds; step++) { \
            int i = (int)below(TABLES), j = (int)below(TABLES); \
            uint64_t r = rnd(), s = rnd() | 1; \
            int op = (int)below(20); \
            if (step % 4096 == 0) most = below(2) ? 7 : TABLE_MOST; /* without and with an index */ \
            if (m_##N[i]->len > most) op = below(20) ? 5 : 9; \
            if (RCE && below(3) == 0) renew((int)below(POOL)); \
            on_end = RCE && below(2) ? end_##N : NULL; \
            on_key = USER && below(2) ? change_##N : NULL; \
            key_random[0] = key_random[1] = s; \
            switch (op) { \
            case 5: case 6: case 7: case 8: \
                remove_##N(0, i, r); \
                note_error(0); \
                remove_##N(1, i, r); \
                note_error(1); \
                break; \
            case 9: \
                if (below(8)) break; \
                clear_##N(0, i); \
                note_error(0); \
                clear_##N(1, i); \
                note_error(1); \
                break; \
            case 10: set_##N(j, D_##N##_copy(m_##N[i]), wrk_table_copy(k_##N[i], &entry_##N)); break; \
            case 11: walk_##N(i); break; \
            case 12: { \
                int64_t n = m_##N[i]->len + below(30); \
                D_##N##_resize(m_##N[i], (wr_len)n); \
                wrk_table_resize(k_##N[i], n, &entry_##N); \
                break; \
            } \
            case 13: if (!below(10)) set_##N(i, D_##N##_new(), wrk_table_new()); break; \
            case 14: case 15: case 16: look_##N(i, r); break; \
            default: \
                assign_##N(0, i, r); \
                note_error(0); \
                assign_##N(1, i, r); \
                note_error(1); \
            } \
            on_end = NULL; \
            on_key = NULL; \
            CHECK(same_##N()); \
        } \
        for (int i = 0; i < TABLES; i++) set_##N(i, NULL, NULL); \
        CHECK(same_notes()); \
    }

#define BY_VALUE(k) (k)
#define BY_ADDRESS(k) (&(k))
#define bad_key(k, loc) wr_panic("key not found", loc)

#define DICT_TEST(N, S, K, V, E, HASH, EQ, RETK, RELK, RCE, RETE, RELE, PASS, KMAKE, KSAME, VMAKE, VREL, VTEST, \
                  MISSING, USER, KRETAIN, KRELEASE, KHASH, KEQ) \
    TABLE_TEST(N, S, K, E, HASH, EQ, RETK, RELK, RCE, RETE, RELE, PASS, KMAKE, KSAME, VTEST, offsetof(E, val), MISSING, \
               USER, KRETAIN, KRELEASE, KHASH, KEQ) \
    WR_DICT_FNS(D_##N, E, K, V, HASH, RETK, RCE, VREL, bad_key, USER) \
    static void assign_##N(int w, int i, uint64_t r) { \
        K k = KMAKE(w, r); \
        V v = VMAKE(w, r >> 16); \
        if (!w) { \
            D_##N##_set(m_##N[i], k, v); \
        } else { \
            V *p = (V *)wrk_put_##S(k_##N[i], PASS(k), &entry_##N); \
            V old = p ? *p : v; \
            if (p) *p = v; \
            VREL(old); \
            (void)old; \
        } \
        if (RCE) RELK(k); \
    } \
    static void look_##N(int i, uint64_t r) { \
        K k = KMAKE(0, r), l = KMAKE(1, r); \
        V *p = D_##N##_ptr(m_##N[i], k); \
        bool found = p != NULL; \
        note_error(0); \
        V *q = (V *)wrk_get_##S(k_##N[i], PASS(l), &entry_##N); \
        note_error(1); \
        CHECK(found == (q != NULL)); \
        if (found && q && !(USER)) { \
            const E *x = (const E *)(const void *)((char *)p - offsetof(E, val)); \
            const E *y = (const E *)(const void *)((char *)q - offsetof(E, val)); \
            CHECK(KSAME(x->key, y->key) && VTEST(x, y)); \
            CHECK(wrk_at_##S(k_##N[i], PASS(l), &entry_##N, 0) == q); \
        } \
        if (RCE) { RELK(k); note_error(0); RELK(l); note_error(1); } \
    }

#define SET_TEST(N, S, K, E, HASH, EQ, RETK, RELK, RCE, RETE, RELE, PASS, KMAKE, KSAME, MISSING, USER, KRETAIN, \
                 KRELEASE, KHASH, KEQ) \
    TABLE_TEST(N, S, K, E, HASH, EQ, RETK, RELK, RCE, RETE, RELE, PASS, KMAKE, KSAME, no_value, sizeof(E), MISSING, \
               USER, KRETAIN, KRELEASE, KHASH, KEQ) \
    WR_SET_FNS(D_##N, E, K, HASH, RETK, USER) \
    static void assign_##N(int w, int i, uint64_t r) { \
        K k = KMAKE(w, r); \
        if (w) wrk_add_##S(k_##N[i], PASS(k), &entry_##N); \
        else D_##N##_add(m_##N[i], k); \
        if (RCE) RELK(k); \
    } \
    static void look_##N(int i, uint64_t r) { \
        K k = KMAKE(0, r), l = KMAKE(1, r); \
        bool found = D_##N##_has(m_##N[i], k); \
        note_error(0); \
        const K *q = (const K *)wrk_get_##S(k_##N[i], PASS(l), &entry_##N); \
        note_error(1); \
        CHECK(found == (q != NULL)); \
        if (RCE) { RELK(k); note_error(0); RELK(l); note_error(1); } \
    }
#define no_value(x, y) true
#define val_num(x, y) ((x)->val == (y)->val)
#define val_str(x, y) str_same((x)->val, (y)->val)
#define val_obj(x, y) obj_same((x)->val, (y)->val)
#define val_parts(x, y) parts_same((x)->val, (y)->val)
#define val_bits(x, y) bits_same((x)->val, (y)->val)
#define nothing(p) ((void)(p))

#define KEYED(K, V) typedef struct D_##K##_##V D_##K##_##V; typedef struct
#define KEYED_SET(K) typedef struct D_##K##_set D_##K##_set; typedef struct

KEYED(int, int) { uint32_t hash; int64_t key; int64_t val; } E_int_int;
DICT_TEST(int_int, i, int64_t, int64_t, E_int_int, wr_hash_key_int, wr_key_eq, wr_ret_none, wr_rel_none, 0, nothing,
          nothing, BY_VALUE, key_i, num_same, i64_of, nothing, val_num, 1, 0, NULL, NULL, NULL, NULL)

KEYED(int, byte) { uint32_t hash; int64_t key; uint8_t val; } E_int_byte;
DICT_TEST(int_byte, i, int64_t, uint8_t, E_int_byte, wr_hash_key_int, wr_key_eq, wr_ret_none, wr_rel_none, 0, nothing,
          nothing, BY_VALUE, key_i, num_same, u8_of, nothing, val_num, 1, 0, NULL, NULL, NULL, NULL)

KEYED(int, obj) { uint32_t hash; int64_t key; Obj *val; } E_int_obj;
#define int_obj_ret(x) Obj_retain((x)->val)
#define int_obj_rel(x) Obj_release((x)->val)
DICT_TEST(int_obj, i, int64_t, Ref, E_int_obj, wr_hash_key_int, wr_key_eq, wr_ret_none, wr_rel_none, 1, int_obj_ret,
          int_obj_rel, BY_VALUE, key_i, num_same, obj_of, Obj_release, val_obj, 1, 0, NULL, NULL, NULL, NULL)

KEYED(float, big) { uint32_t hash; double key; Big val; } E_float_big;
DICT_TEST(float_big, f, double, Big, E_float_big, wr_hash_key_f64, wr_key_eq_float, wr_ret_none, wr_rel_none, 0,
          nothing, nothing, BY_VALUE, key_f, float_same, big_of, nothing, val_bits, 3, 0, NULL, NULL, NULL, NULL)

KEYED(str, int) { uint32_t hash; wr_str *key; int64_t val; } E_str_int;
#define key_str_ret(x) wr_str_retain((x)->key)
#define key_str_rel(x) wr_str_release((x)->key)
DICT_TEST(str_int, s, Text, int64_t, E_str_int, wr_hash_key_str, wr_key_same, wr_str_retain, wr_str_release, 1,
          key_str_ret, key_str_rel, BY_VALUE, key_s, str_same, i64_of, nothing, val_num, 6, 0, NULL, NULL, NULL, NULL)

KEYED(str, parts) { uint32_t hash; wr_str *key; Parts val; } E_str_parts;
#define str_parts_ret(x) (wr_str_retain((x)->key), Parts_retain((x)->val))
#define str_parts_rel(x) (wr_str_release((x)->key), Parts_release((x)->val))
DICT_TEST(str_parts, s, Text, Parts, E_str_parts, wr_hash_key_str, wr_key_same, wr_str_retain, wr_str_release, 1,
          str_parts_ret, str_parts_rel, BY_VALUE, key_s, str_same, parts_of, Parts_release, val_parts, 6, 0, NULL,
          NULL, NULL, NULL)

KEYED(tuple, str) { uint32_t hash; Tuple key; wr_str *val; } E_tuple_str;
#define TUPLE_HASH(k) wr_mix((uint64_t)tuple_hash(&(k)))
static bool tuple_equal(Tuple a, Tuple b) { return tuple_eq(&a, &b); }
#define tuple_str_ret(x) (Tuple_retain((x)->key), wr_str_oretain((x)->val))
#define tuple_str_rel(x) (Tuple_release((x)->key), wr_str_release((x)->val))
DICT_TEST(tuple_str, u, Tuple, Text, E_tuple_str, TUPLE_HASH, tuple_equal, Tuple_retain, Tuple_release, 1,
          tuple_str_ret, tuple_str_rel, BY_ADDRESS, key_tuple, tuple_same, ostr_of, wr_str_release, val_str, 0, 0,
          tuple_retain, tuple_release, tuple_hash, tuple_eq)

/* The value is not at a multiple of 8. */
KEYED(point, int) { uint32_t hash; _Alignas(8) Triple key; int32_t val; } E_point_int;
#define POINT_HASH(k) wr_mix((uint64_t)point_hash(&(k)))
static bool point_equal(Triple a, Triple b) { return point_eq(&a, &b); }
static Triple key_triple(int w, uint64_t r) {
    Point p = key_point(w, r);
    return (Triple){p.a, p.b, 5};
}
static int32_t i32_of(int w, uint64_t r) { return (void)w, (int32_t)r; }
DICT_TEST(point_int, u, Triple, int32_t, E_point_int, POINT_HASH, point_equal, wr_ret_none, wr_rel_none, 0, nothing,
          nothing, BY_ADDRESS, key_triple, bits_same, i32_of, nothing, val_num, 0, 0, NULL, NULL, point_hash,
          point_eq)

KEYED(user, obj) { uint32_t hash; Obj *key; Obj *val; } E_user_obj;
#define user_obj_ret(x) (Obj_retain((x)->key), Obj_retain((x)->val))
#define user_obj_rel(x) (Obj_release((x)->key), Obj_release((x)->val))
static void key_obj_retain(void *k) { Obj_retain(*(Obj **)k); }
static void key_obj_release(void *k) { Obj_release(*(Obj **)k); }
DICT_TEST(user_obj, u, Ref, Ref, E_user_obj, OBJ_HASH, obj_eq, Obj_retain, Obj_release, 1, user_obj_ret, user_obj_rel,
          BY_ADDRESS, key_obj, obj_same, obj_of, Obj_release, val_obj, 0, 1, key_obj_retain, key_obj_release,
          user_hash, user_eq)

KEYED_SET(int) { uint32_t hash; int64_t key; } E_int_set;
SET_TEST(int_set, i, int64_t, E_int_set, wr_hash_key_int, wr_key_eq, wr_ret_none, wr_rel_none, 0, nothing, nothing,
         BY_VALUE, key_i, num_same, 1, 0, NULL, NULL, NULL, NULL)
KEYED_SET(float) { uint32_t hash; double key; } E_float_set;
SET_TEST(float_set, f, double, E_float_set, wr_hash_key_f64, wr_key_eq_float, wr_ret_none, wr_rel_none, 0, nothing,
         nothing, BY_VALUE, key_f, float_same, 3, 0, NULL, NULL, NULL, NULL)
KEYED_SET(str) { uint32_t hash; wr_str *key; } E_str_set;
SET_TEST(str_set, s, Text, E_str_set, wr_hash_key_str, wr_key_same, wr_str_retain, wr_str_release, 1, key_str_ret,
         key_str_rel, BY_VALUE, key_s, str_same, 6, 0, NULL, NULL, NULL, NULL)
KEYED_SET(tuple) { uint32_t hash; Tuple key; } E_tuple_set;
#define tuple_set_ret(x) Tuple_retain((x)->key)
#define tuple_set_rel(x) Tuple_release((x)->key)
SET_TEST(tuple_set, u, Tuple, E_tuple_set, TUPLE_HASH, tuple_equal, Tuple_retain, Tuple_release, 1, tuple_set_ret,
         tuple_set_rel, BY_ADDRESS, key_tuple, tuple_same, 0, 0, tuple_retain, tuple_release, tuple_hash, tuple_eq)
KEYED_SET(user) { uint32_t hash; Obj *key; } E_user_set;
#define user_set_ret(x) Obj_retain((x)->key)
#define user_set_rel(x) Obj_release((x)->key)
SET_TEST(user_set, u, Ref, E_user_set, OBJ_HASH, obj_eq, Obj_retain, Obj_release, 1, user_set_ret, user_set_rel,
         BY_ADDRESS, key_obj, obj_same, 0, 1, key_obj_retain, key_obj_release, user_hash, user_eq)

/* Full tables in which some of the entries were removed: where the next one goes, and how much room there is then. */
static void test_growth(void) {
    static const int sizes[] = {8, 20, 40, 80, 160};
    for (int i = 0; i < TABLES; i++) set_int_int(i, D_int_int_new(), wrk_table_new());
    for (int n = 0; n < 5; n++) {
        for (int gone = 0; gone < sizes[n]; gone++) {
            set_int_int(0, D_int_int_new(), wrk_table_new());
            for (int i = 0; i < sizes[n]; i++) {
                D_int_int_set(m_int_int[0], i, i);
                *(int64_t *)wrk_put_i(k_int_int[0], i, &entry_int_int) = i;
            }
            for (int i = 0; i < gone; i++) {
                CHECK(D_int_int_remove(m_int_int[0], i) && wrk_remove_i(k_int_int[0], i, &entry_int_int));
            }
            D_int_int_set(m_int_int[0], -1, 7);
            *(int64_t *)wrk_put_i(k_int_int[0], -1, &entry_int_int) = 7;
            CHECK(same_int_int());
        }
    }
    for (int i = 0; i < TABLES; i++) set_int_int(i, NULL, NULL);
}

/* The end of a key puts a new entry where the removed one was, whose value is released after that. */
static void put_when_0_ends(int w, int64_t id) {
    if (id == 0) assign_user_obj(w, 0, 1000);
}
static void test_remove(void) {
    for (int i = 0; i < TABLES; i++) set_user_obj(i, D_user_obj_new(), wrk_table_new());
    for (int w = 0; w < 2; w++) {
        Obj *key = obj_new(w, 0), *val = obj_new(w, 1), *equal = obj_new(w, 330);
        if (w) *(Obj **)wrk_put_u(k_user_obj[0], &key, &entry_user_obj) = val;
        else D_user_obj_set(m_user_obj[0], key, val);
        Obj_release(key);
        on_end = put_when_0_ends;
        CHECK(w ? wrk_remove_u(k_user_obj[0], &equal, &entry_user_obj) : D_user_obj_remove(m_user_obj[0], equal));
        on_end = NULL;
        Obj_release(equal);
        CHECK((w ? k_user_obj[0]->len : m_user_obj[0]->len) == 1);
    }
    CHECK(same_user_obj());
    for (int i = 0; i < TABLES; i++) set_user_obj(i, NULL, NULL);
    notes[0].len = notes[1].len = 0;
}

/* Texts are compared only when their hashes are equal, which the tests above do not get with different texts. */
static void test_same_bytes(void) {
    for (size_t n = 0; n < 100; n++) {
        char a[100], b[100];
        for (size_t i = 0; i < n; i++) a[i] = b[i] = (char)rnd();
        CHECK(wrk_same_bytes(a, b, n));
        for (size_t i = 0; i < n; i++) {
            b[i] ^= (char)(1 << below(8));
            CHECK(!wrk_same_bytes(a, b, n));
            b[i] = a[i];
        }
    }
}

/* ------------------------------------------------------------- containers in themselves */

/* A node has a list of nodes and a dict of nodes, so releasing one can take as many steps as there are nodes. */
typedef struct Node { wr_obj h; int64_t id; int w; void *list, *dict; } Node;
typedef struct L_node L_node;
typedef struct { uint32_t hash; int64_t key; Node *val; } E_node;
typedef struct D_node D_node;
static WR_HOT_NOINLINE void Node_drop(void *p);
static Node *Node_retain(Node *n) { return n->h.rc++, n; }
static void Node_release(Node *n) { if (n && --n->h.rc == 0) Node_drop(n); }
static void node_end(void *p) { Node_drop(p); }
static void node_entry_retain(void *e) { Node_retain(((E_node *)e)->val); }
static void node_entry_release(void *e) { Node_release(((E_node *)e)->val); }
#define node_ret(e) Node_retain((e)->val)
#define node_rel(e) Node_release((e)->val)
WR_LIST_STRUCT(L_node, Node *)
WR_LIST_FNS(L_node, Node *, 1, Node_retain, Node_release, 1)
WR_TABLE_STRUCT(D_node, E_node)
WR_TABLE_FNS(D_node, E_node, int64_t, wr_hash_key_int, wr_key_eq, wr_ret_none, wr_rel_none, 1, node_ret, node_rel, 1, 0)
WR_DICT_FNS(D_node, E_node, int64_t, Node *, wr_hash_key_int, wr_ret_none, 1, Node_release, bad_key, 0)
static const wrk_elem elem_node = {sizeof(Node *), WRK_REF, 1, NULL, node_end};
static const wrk_entry entry_node = {sizeof(E_node), offsetof(E_node, val), 1, 0, 1, node_entry_retain,
                                     node_entry_release, NULL, NULL, NULL, NULL};

static void Node_drop(void *p) {
    Node *n = (Node *)p;
    WR_DROP_ENTER(1, p, Node_drop)
    note(n->w, n->id);
    note(n->w, wr_drop_depth);
    if (n->w) {
        if (n->list) wrk_list_drop((wrk_list *)n->list, &elem_node);
        if (n->dict) wrk_table_drop((wrk_table *)n->dict, &entry_node);
    } else {
        if (n->list) L_node_drop(n->list);
        if (n->dict) D_node_drop(n->dict);
    }
    wr_free(n, sizeof(Node));
    WR_DROP_LEAVE(1)
}
static Node *node_new(int w, int64_t id) {
    Node *n = (Node *)wr_alloc(sizeof(Node));
    *n = (Node){.h = {.rc = 1}, .id = id, .w = w};
    return n;
}
/* Takes the child. */
static void node_add(Node *n, Node *child, bool dict) {
    if (n->w && dict) {
        if (!n->dict) n->dict = wrk_table_new();
        *(Node **)wrk_put_i((wrk_table *)n->dict, child->id, &entry_node) = child;
    } else if (n->w) {
        if (!n->list) n->list = wrk_list_new(0, sizeof(Node *));
        wrk_list *l = (wrk_list *)n->list;
        if (l->len == l->cap) wrk_list_grow(l, sizeof(Node *));
        ((Node **)(void *)l->data)[l->len++] = child;
    } else if (dict) {
        if (!n->dict) n->dict = D_node_new();
        D_node_set((D_node *)n->dict, child->id, child);
    } else {
        if (!n->list) n->list = L_node_new(0);
        L_node_push((L_node *)n->list, child);
    }
}
static void test_deep(int64_t most) {
    enum { RECENT = 64 };
    for (step = 0; step < 60; step++) {
        int64_t n = 1 + below(step % 10 ? 2000 : most);
        int chain = (int)below(4); /* how likely the next node goes into the last one */
        uint64_t s = rnd() | 1;
        Node *top[2];
        for (int w = 0; w < 2; w++) {
            uint64_t r = s;
            Node *recent[RECENT];
            top[w] = recent[0] = node_new(w, 0);
            for (int64_t i = 1; i < n; i++) {
                uint64_t x = next_random(&r);
                int64_t known = i < RECENT ? i : RECENT;
                Node *c = node_new(w, i);
                node_add(recent[x % 4 < (unsigned)chain ? (i - 1) % RECENT : (int64_t)(x >> 8) % known], c, x >> 40 & 1);
                recent[i % RECENT] = c;
            }
        }
        Node_release(top[0]);
        CHECK(wr_drop_depth == 0 && wr_drop_len == 0);
        Node_release(top[1]);
        CHECK(wr_drop_depth == 0 && wr_drop_len == 0);
        CHECK(notes[0].len == (size_t)n * 2);
        CHECK(same_notes());
    }
}

/* ------------------------------------------------------------- functions of the library */

typedef struct L_text L_text;
WR_LIST_STRUCT(L_text, wr_str *)
WR_LIST_FNS(L_text, wr_str *, 1, wr_str_retain, wr_str_release, 0)
WR_LIST_STR_FNS(L_text)
typedef struct L_raw L_raw;
WR_LIST_STRUCT(L_raw, uint8_t)
WR_LIST_FNS(L_raw, uint8_t, 0, wr_ret_none, wr_rel_none, 0)
WR_LIST_BYTE_FNS(L_raw)

static const wrk_elem elem_text = {sizeof(wr_str *), WRK_FIXED, 0, NULL, str_end};

/* Compares and releases two lists of texts, which may both be NULL. */
static bool texts_same(L_text *m, wrk_list *k) {
    bool ok = !m == !k;
    if (m && k) {
        ok = m->len == k->len && m->cap == k->cap;
        for (wr_len i = 0; ok && i < m->len; i++) ok = str_same(m->data[i], ((wr_str **)(void *)k->data)[i]);
    }
    if (m) L_text_drop(m);
    if (k) wrk_list_drop(k, &elem_text);
    return ok;
}
static wr_str *S(const char *s) { return wr_str_from_cstr(s); }

static void test_library(int64_t rounds) {
    wr_str *seps[] = {S(","), S("ab"), S("x"), S("aaa")};
    for (step = 0; step < rounds; step++) {
        char text[200];
        int n = (int)below(180);
        for (int i = 0; i < n; i++) text[i] = ",,ab x\t\na"[below(9)];
        wr_str *s = wr_str_new(text, n), *sep = seps[below(4)];
        CHECK(texts_same(L_text_split(s, sep, 0), wrk_split(s, sep, 0)));
        CHECK(texts_same(L_text_split_ws(s), wrk_split_ws(s)));
        L_text *m = L_text_split(s, sep, 0);
        wrk_list *k = wrk_split(s, sep, 0);
        wr_str *a = L_text_join(sep, m), *b = wrk_join(sep, k);
        CHECK(wr_str_eq(a, b) && wr_str_eq(a, s));
        wr_str_release(a);
        wr_str_release(b);
        CHECK(texts_same(m, k));
        wr_str_release(s);
    }
    for (int i = 0; i < 4; i++) wr_str_release(seps[i]);

    char *args[] = {(char *)"program", (char *)"one", (char *)"", (char *)"th\xc3\xa9"};
    int argc = wr_argc;
    char **argv = wr_argv;
    for (wr_argc = 0; wr_argc <= 4; wr_argc++) {
        wr_argv = args;
        CHECK(texts_same(L_text_args(), wrk_args()));
    }
    wr_argc = argc;
    wr_argv = argv;

    wr_str *variable = S("WR_TEST_TMP"), *folder = wr_env(variable);
    char name[1000];
    snprintf(name, sizeof name, "%s/kilat-files", folder ? folder->data : ".");
    wr_str *dir = S(name);
    wr_str_release(variable);
    if (folder) wr_str_release(folder);
    CHECK(wr_make_dir(dir));
    CHECK(texts_same(L_text_list_dir(dir), wrk_list_dir(dir)));
    static const char *const files[] = {"b", "a", "\xc3\xa9", "B.txt"};
    for (int i = 0; i < 4; i++) {
        snprintf(name, sizeof name, "%s/%s", dir->data, files[i]);
        wr_str *path = S(name);
        uint8_t data[300];
        for (int j = 0; j < 300; j++) data[j] = (uint8_t)rnd();
        wrk_list *k = wrk_list_of(data, i * 100, &elem_byte);
        L_raw *m = L_raw_of(data, i * 100);
        CHECK(wrk_write_bytes(path, k, 0) && L_raw_write_bytes(path, m, 1) && wrk_write_bytes(path, k, 1));
        CHECK(!wrk_write_bytes(path, k, 2));
        wrk_list *kr = wrk_read_bytes(path);
        L_raw *mr = L_raw_read_bytes(path);
        CHECK(kr->len == 3 * i * 100 && mr->len == kr->len && mr->cap == kr->cap);
        CHECK(!i || (!memcmp(kr->data + 200 * i, data, (size_t)i * 100) && !memcmp(kr->data, mr->data, (size_t)kr->len)));
        wrk_list_drop(k, &elem_byte);
        wrk_list_drop(kr, &elem_byte);
        L_raw_drop(m);
        L_raw_drop(mr);
        wr_str_release(path);
    }
    CHECK(texts_same(L_text_list_dir(dir), wrk_list_dir(dir)));
    wrk_list *k = wrk_list_dir(dir);
    CHECK(k->len == 4);
    for (wr_len i = 0; i < k->len; i++) {
        snprintf(name, sizeof name, "%s/%s", dir->data, ((wr_str **)(void *)k->data)[i]->data);
        wr_str *path = S(name);
        CHECK(wr_remove_file(path));
        wr_str_release(path);
    }
    CHECK(wr_os_rmdir(dir));
    wrk_list_drop(k, &elem_text);
    CHECK(!wrk_list_dir(dir) && !wrk_read_bytes(dir));
    wr_str_release(dir);
}

/* ------------------------------------------------------------------- function values */

typedef struct { wr_closure c; void *held[3]; } Fn;

static void drop_fn(Fn *f) { wr_free(f, sizeof(Fn)); }
/* One function for each kind, so that they can be told apart by it. */
#define DROP(n) static void drop_##n(void *p) { note(0, n); drop_fn((Fn *)p); }
DROP(1) DROP(2) DROP(3) DROP(4) DROP(5) DROP(6) DROP(7) DROP(8)
static Fn *fn_new(void (*drop)(void *), void *a, void *b) {
    Fn *f = (Fn *)wr_alloc(sizeof(Fn));
    *f = (Fn){.c = {1, NULL, drop}, .held = {a, b, NULL}};
    return f;
}
static Fn fixed_a = {.c = {WR_IMMORTAL, NULL, NULL}}, fixed_b = {.c = {WR_IMMORTAL, NULL, NULL}};
static Fn fixed_c = {.c = {WR_IMMORTAL, NULL, NULL}};
static wr_closure *make_7(void) { return &fn_new(drop_7, NULL, NULL)->c; }

WR_LIT(name_a, 1, 1, "a");
WR_LIT(name_m, 6, 6, "method");
WR_LIT(name_held, 4, 4, "held");

static bool named(const Fn *f, const char *want) { return !strcmp(wrk_fn_name(&f->c)->data, want); }

static void test_functions(void) {
    enum { FNS = 400 };
    static wrk_fn fns[FNS];
    static Fn others[FNS];
    const uint32_t first = offsetof(Fn, held), second = first + 8;
    fns[0] = (wrk_fn){.key = &fixed_a, .name = name_a, .origin = 1, .id = 1};
    fns[1] = (wrk_fn){.key = (void *)drop_1, .wrapper = 1};
    fns[2] = (wrk_fn){.key = (void *)drop_2, .name = name_m, .bound = 1, .origin = 2};
    fns[3] = (wrk_fn){.key = (void *)drop_3, .bound = 1, .origin = 2, .name = name_m}; /* the same method, made elsewhere */
    fns[4] = (wrk_fn){.key = (void *)drop_4, .held = second};
    fns[5] = (wrk_fn){.key = (void *)drop_5, .held = second, .held_fn = 1};
    fns[6] = (wrk_fn){.key = (void *)drop_6, .is_class = 1, .origin = 3, .id = -7};
    fns[7] = (wrk_fn){.key = (void *)drop_7, .id = 8, .make = make_7};
    fns[8] = (wrk_fn){.key = &fixed_b, .origin = 2}; /* not bound */
    for (int i = 9; i < FNS; i++) fns[i] = (wrk_fn){.key = &others[i], .id = 1000 + i, .origin = 1000u + (uint32_t)i};
    test_program = (wr_program){.fns = fns, .fn_count = FNS};

    int64_t x, y;
    Fn *w = fn_new(drop_1, &fixed_a, NULL), *ww = fn_new(drop_1, w, NULL);
    Fn *m1 = fn_new(drop_2, &x, NULL), *m2 = fn_new(drop_3, &x, NULL), *m3 = fn_new(drop_2, &y, NULL);
    Fn *h = fn_new(drop_4, NULL, name_held), *hh = fn_new(drop_5, NULL, h), *hw = fn_new(drop_5, NULL, ww);
    Fn *cls = fn_new(drop_6, NULL, NULL), *cw = fn_new(drop_1, cls, NULL), *host = fn_new(drop_8, NULL, NULL);
#define SAME_FN(a, b) \
    (wrk_fn_same(&(a)->c, &(b)->c) && wrk_fn_same(&(b)->c, &(a)->c) && wrk_fn_hash(&(a)->c) == wrk_fn_hash(&(b)->c))
#define OTHER_FN(a, b) (!wrk_fn_same(&(a)->c, &(b)->c) && !wrk_fn_same(&(b)->c, &(a)->c))
    CHECK(SAME_FN(&fixed_a, &fixed_a) && SAME_FN(w, &fixed_a) && SAME_FN(ww, w) && SAME_FN(ww, &fixed_a));
    CHECK(SAME_FN(m1, m2) && OTHER_FN(m1, m3) && OTHER_FN(m1, &fixed_b) && OTHER_FN(&fixed_a, &fixed_b));
    CHECK(SAME_FN(h, h) && OTHER_FN(h, hh) && SAME_FN(host, host) && OTHER_FN(host, &fixed_c) && OTHER_FN(h, host));
    CHECK(named(&fixed_a, "a") && named(ww, "a") && named(m1, "method"));
    CHECK(named(h, "held") && named(hh, "held") && named(hw, "a"));
    CHECK(named(host, "<function>") && named(&fixed_c, "<function>") && named(cls, "<function>"));
    CHECK(wrk_fn_is_class(&cls->c) && wrk_fn_is_class(&cw->c) && !wrk_fn_is_class(&w->c) && !wrk_fn_is_class(&host->c));
    CHECK(wrk_fn_id(&fixed_a.c) == 1 && wrk_fn_id(&cls->c) == -7 && wrk_fn_id(&host->c) == 0 && wrk_fn_id(&h->c) == 0);
    CHECK(wrk_fn_of(1) == &fixed_a.c);
    for (int i = 9; i < FNS; i++) CHECK(wrk_fn_id(&others[i].c) == 1000 + i && wrk_fn_of(1000 + i) == &others[i].c);
    wr_closure *made = wrk_fn_of(8);
    CHECK(made->drop == drop_7 && wrk_fn_id(made) == 8);
    wr_closure_release(made);
    /* The same formula as in host.rs */
    CHECK(wrk_fn_hash(&fixed_a.c) == wr_hash_combine(1, wr_hash_i64(0)));
    CHECK(wrk_fn_hash(&m1->c) == wr_hash_combine(2, wr_hash_i64((int64_t)(uintptr_t)&x)));
    CHECK(wrk_fn_hash(&host->c) == wr_hash_combine(0, wr_hash_i64((int64_t)(uintptr_t)host)));
    Fn *all[] = {w, ww, m1, m2, m3, h, hh, hw, cls, cw, host};
    for (size_t i = 0; i < sizeof all / sizeof *all; i++) wr_closure_release(&all[i]->c);
    notes[0].len = 0;
}

/* --------------------------------------------------------------------------- panics */

/* Runs `f` in a process of its own; what it writes to stderr, with the exit code behind it. */
#if defined(WRK_WINDOWS)
/* Nothing like `fork`: this program starts again with the number of this call. There it does the same as here, with
 * NULL for the calls in front of this one. */
static int64_t words_of;
static const char *last_words(void (*f)(void)) {
    static char text[2][4096];
    static int64_t calls;
    char *t = text[++calls & 1], command[1000];
    if (words_of) {
        if (calls < words_of) return NULL;
        f();
        wr_exit(0);
    }
    const char *const parts[] = {wr_argv[0], "last-words"};
    size_t n = 0;
    for (int i = 0; i < 2; i++) n += (size_t)snprintf(command + n, sizeof command - n, "%s", parts[i]) + 1;
    n += (size_t)snprintf(command + n, sizeof command - n, "%lld", (long long)calls);
    wr_str *line = wr_str_from_bytes(command, (wr_len)n);
    int64_t code = wr_os_run(line, wr_empty, wr_empty, wr_empty, WO_NO_INPUT | WO_ERR, 0);
    wr_str *words = wr_os_run_text(1);
    snprintf(t, sizeof text[0], "%s(%d)", words->data, (int)code);
    wr_str_release(line);
    wr_str_release(words);
    return t;
}
#else
static const char *last_words(void (*f)(void)) {
    static char text[2][4096];
    static int turn;
    char *t = text[turn ^= 1];
    int fd[2], status;
    size_t n = 0;
    wr_flush();
    if (pipe(fd) != 0) return "no pipe";
    pid_t pid = fork();
    if (pid == 0) {
        dup2(fd[1], 2);
        close(fd[0]);
        close(fd[1]);
        f();
        _exit(0);
    }
    close(fd[1]);
    for (ssize_t k; n < 4000 && (k = read(fd[0], t + n, 4000 - n)) > 0;) n += (size_t)k;
    close(fd[0]);
    waitpid(pid, &status, 0);
    snprintf(t + n, 90, "(%d)", WIFEXITED(status) ? WEXITSTATUS(status) : -1);
    return t;
}
#endif
/* NULL, or what is different. */
static const char *ends_differ(void (*m)(void), void (*k)(void), const char *want) {
    const char *a = last_words(m), *b = last_words(k);
    if (!a || !b) return NULL;
    if (strcmp(a, b)) return b;
    return strcmp(b, want) ? b : NULL;
}
#define SAME_END(m, k, want) do { \
        const char *got = ends_differ(m, k, want); \
        checks++; \
        if (got) fail(__func__, __LINE__, got); \
    } while (0)

#define MISSING_KEY(NAME, S, K, HASH, EQ, BADKEY, KEY, N_MISSING) \
    typedef struct DM_##NAME DM_##NAME; \
    typedef struct { uint32_t hash; K key; int64_t val; } EM_##NAME; \
    WR_TABLE_STRUCT(DM_##NAME, EM_##NAME) \
    WR_TABLE_FNS(DM_##NAME, EM_##NAME, K, HASH, EQ, wr_ret_none, wr_rel_none, 0, nothing, nothing, 0, 0) \
    WR_DICT_FNS(DM_##NAME, EM_##NAME, K, int64_t, HASH, wr_ret_none, 0, nothing, BADKEY, 0) \
    static void m_miss_##NAME(void) { DM_##NAME##_at(DM_##NAME##_new(), KEY, WR_LOC(1, 77)); } \
    static void k_miss_##NAME(void) { \
        static const wrk_entry e = {.size = 24, .val = 16, .missing = N_MISSING, .hash = tuple_hash, .eq = tuple_eq}; \
        wrk_at_##S(wrk_table_new(), KEY, &e, WR_LOC(1, 77)); \
    }
MISSING_KEY(int, i, int64_t, wr_hash_key_int, wr_key_eq, wr_badkey_i64, -5, 1)
MISSING_KEY(u64, i, int64_t, wr_hash_key_int, wr_key_eq, wr_badkey_u64, -5, 2)
MISSING_KEY(f64, f, double, wr_hash_key_f64, wr_key_eq_float, wr_badkey_f64, 0.1, 3)
#define bad_f32(k, loc) wr_badkey_f32((float)(k), loc)
MISSING_KEY(f32, f, double, wr_hash_key_f64, wr_key_eq_float, bad_f32, (double)0.1f, 4)
MISSING_KEY(true, i, int64_t, wr_hash_key_int, wr_key_eq, wr_badkey_bool, 1, 5)
MISSING_KEY(false, i, int64_t, wr_hash_key_int, wr_key_eq, wr_badkey_bool, 0, 5)
MISSING_KEY(str, s, const wr_str *, wr_hash_key_str, wr_key_same, wr_badkey_str, lit_long, 6)
MISSING_KEY(enum, i, int64_t, wr_hash_key_int, wr_key_eq, wr_badkey_other, 3, 0)
MISSING_KEY(tuple, u, const void *, tuple_hash, tuple_eq, wr_badkey_other, &(Tuple){0}, 0)

static void m_gone(void) {
    D_int_int *d = D_int_int_new();
    D_int_int_set(d, 1, 2);
    D_int_int_entry(d, 1, WR_LOC(0, 3));
}
static void k_gone(void) {
    wrk_table *d = wrk_table_new();
    wrk_put_i(d, 1, &entry_int_int);
    wrk_table_at(d, 1, &entry_int_int, WR_LOC(0, 3));
}
static void m_removed(void) {
    D_int_int *d = D_int_int_new();
    D_int_int_set(d, 1, 2);
    D_int_int_set(d, 2, 2);
    D_int_int_remove(d, 1);
    D_int_int_entry(d, 0, WR_LOC(0, 3));
}
static void k_removed(void) {
    wrk_table *d = wrk_table_new();
    wrk_put_i(d, 1, &entry_int_int);
    wrk_put_i(d, 2, &entry_int_int);
    wrk_remove_i(d, 1, &entry_int_int);
    wrk_table_at(d, 0, &entry_int_int, WR_LOC(0, 3));
}
static void k_before(void) {
    wrk_table *d = wrk_table_new();
    wrk_put_i(d, 1, &entry_int_int);
    wrk_table_at(d, -1, &entry_int_int, WR_LOC(0, 3));
}
static void m_sep(void) { L_text_split(lit_long, wr_empty, WR_LOC(1, 2)); }
static void k_sep(void) { wrk_split(lit_long, wr_empty, WR_LOC(1, 2)); }
static void m_new(void) { L_int_new(INT64_MAX / 8 + 1); }
static void k_new(void) { wrk_list_new(INT64_MAX / 8 + 1, 8); }
static void m_reserve(void) { L_int_reserve(L_int_new(0), INT64_MAX); }
static void k_reserve(void) { wrk_list_reserve(wrk_list_new(0, 8), INT64_MAX, 8); }
static void m_repeat(void) { int64_t x[3] = {0}; L_int_repeat(L_int_of(x, 3), INT64_MAX / 2); }
static void k_repeat(void) {
    int64_t x[3] = {0};
    wrk_list_repeat(wrk_list_of(x, 3, &elem_int), INT64_MAX / 2, &elem_int);
}
static void m_repeat2(void) { int64_t x[3] = {0}; L_int_repeat(L_int_of(x, 3), INT64_MAX / 8); }
static void k_repeat2(void) {
    int64_t x[3] = {0};
    wrk_list_repeat(wrk_list_of(x, 3, &elem_int), INT64_MAX / 8, &elem_int);
}
static void m_table(void) { D_int_int_resize(D_int_int_new(), (wr_len)1 << 32); }
static void k_table(void) { wrk_table_resize(wrk_table_new(), (int64_t)1 << 32, &entry_int_int); }
static void no_function(void) { wrk_fn_of(0); }
static void no_function2(void) { wrk_fn_of(-7); }
static void no_function3(void) { wrk_fn_of(2); }

static void test_panics(void) {
    static const char *const files[] = {"zero.wr", "dir/one.wr"};
    test_program.files = files;
#define MISSING(NAME, TEXT) \
    SAME_END(m_miss_##NAME, k_miss_##NAME, "panic: key not found" TEXT "\n  at dir/one.wr:77\n(101)")
    MISSING(int, ": -5");
    MISSING(u64, ": 18446744073709551611");
    MISSING(f64, ": 0.1");
    MISSING(f32, ": 0.1");
    MISSING(true, ": true");
    MISSING(false, ": false");
    MISSING(str, ": a text that is never freed");
    MISSING(enum, "");
    MISSING(tuple, "");
#define CHANGED "panic: collection changed during iteration\n  at zero.wr:3\n(101)"
    SAME_END(m_gone, k_gone, CHANGED);
    SAME_END(m_removed, k_removed, CHANGED);
    SAME_END(m_gone, k_before, CHANGED);
    SAME_END(m_sep, k_sep, "panic: empty separator\n  at dir/one.wr:2\n(101)");
#define MEMORY "panic: out of memory\n(101)"
    SAME_END(m_new, k_new, MEMORY);
    SAME_END(m_reserve, k_reserve, MEMORY);
    SAME_END(m_repeat, k_repeat, MEMORY);
    SAME_END(m_repeat2, k_repeat2, MEMORY);
    SAME_END(m_table, k_table, MEMORY);
    SAME_END(no_function, no_function2, "panic: no such function\n(101)");
    SAME_END(no_function, no_function3, "panic: no such function\n(101)");
}

int main(int argc, char **argv) {
    int64_t rounds = 20000;
    wr_rt_init(argc, argv);
#if defined(WRK_WINDOWS)
    if (wr_argc == 3 && !strcmp(wr_argv[1], "last-words")) {
        wr_str *number = wr_arg_at(1);
        wr_parse_int(number, &words_of);
        test_panics();
    }
#endif
    wr_str *arg = wr_arg_at(0);
    wr_parse_int(arg, &rounds);
    wr_str_release(arg);
    for (int k = 0; k < POOL; k++) renew(k);

    test_list_int(rounds);
    test_list_byte(rounds);
    test_list_short(rounds / 2);
    test_list_float(rounds / 2);
    test_list_triple(rounds / 2);
    test_list_big(rounds / 4);
    test_list_str(rounds);
    test_list_obj(rounds);
    test_list_parts(rounds);
    test_table_int_int(rounds);
    test_table_int_byte(rounds / 2);
    test_table_int_obj(rounds);
    test_table_float_big(rounds);
    test_table_str_int(rounds);
    test_table_str_parts(rounds);
    test_table_tuple_str(rounds);
    test_table_point_int(rounds);
    test_table_user_obj(rounds * 2);
    test_table_int_set(rounds);
    test_table_float_set(rounds);
    test_table_str_set(rounds);
    test_table_tuple_set(rounds);
    test_table_user_set(rounds * 2);
    test_growth();
    test_remove();
    test_same_bytes();
    test_deep(rounds * 10);
    test_library(rounds / 20);
    test_functions();
    test_panics();

    step = 0;
    for (int w = 0; w < 2; w++)
        for (int k = 0; k < POOL; k++) {
            Obj_release(objs[w][k]);
            wr_str_release(strs[w][k]);
        }
    free(notes[0].at);
    free(notes[1].at);
#if defined(WR_DEBUG)
    CHECK(wr_live_objects == 0);
#endif
    wr_free(wrk_fns.at, ((size_t)wrk_fns.mask + 1) * sizeof(uint32_t));
    wr_write_i64(1, checks);
    put(" checks, ");
    wr_write_i64(1, failures);
    put(" failed\n");
    wr_flush();
#if defined(WRK_CHECKED)
    wrk_check_end();
#endif
    return failures != 0;
}
