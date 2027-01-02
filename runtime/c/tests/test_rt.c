/* Tests every function of wear_rt.h. Exit status 0 when all checks pass.
 *
 *   test_rt                all checks; uses the directory given in WR_TEST_TMP (default ".")
 *   test_rt <mode> ...     behaviour that ends the process or needs a special stdin, driven by run.py
 */
#include "../wear_rt.h"

const char *const wr_files[] = {"zero.wr", "dir/one.wr"};

#if defined(WR_TEST_HEAP)
/* The wasm heap on top of a reserved range of native memory. */
#include <sys/mman.h>
#define WR_OWN_HEAP 1
static char *sim_base;
static size_t sim_pages, sim_limit = 1 << 14; /* 1 GiB */
static char *wr_heap_first(void) {
    return sim_base + 1000;
}
static size_t wr_mem_pages(void) { return sim_pages; }
static bool wr_mem_grow(size_t n) {
    if (sim_pages + n > sim_limit) return false;
    sim_pages += n;
    return true;
}
static char *wr_mem_end(void) { return sim_base + (sim_pages << 16); }
#endif

#include "../wear_rt.c"

static int checks, failures;

static void put(const char *s) { wr_write(1, s, (wr_len)strlen(s)); }
static void put_i(int64_t v) { wr_write_i64(1, v); }

static void fail(int line, const char *what) {
    failures++;
    put("FAILED line ");
    put_i(line);
    put(": ");
    put(what);
    put("\n");
}

#define CHECK(c) do { checks++; if (!(c)) fail(__LINE__, #c); } while (0)

static wr_str *S(const char *s) { return wr_str_from_cstr(s); }

/* Compares and releases `s`; also checks the invariants of a string. */
static bool is(wr_str *s, const char *want) {
    size_t n = strlen(want);
    bool ok = s && (size_t)s->len == n && !memcmp(s->data, want, n) && s->data[n] == 0 && s->cap >= s->len &&
              s->cps == wr_utf8_count(s->data, s->len);
    if (!ok) {
        put("  got  \"");
        if (s) wr_write_str(1, s);
        put("\"\n  want \"");
        put(want);
        put("\"\n");
    }
    if (s) wr_str_release(s);
    return ok;
}
#define IS(s, want) do { checks++; if (!is(s, want)) fail(__LINE__, #s); } while (0)

/* xorshift, the same sequence everywhere */
static uint64_t seed = 88172645463325252ull;
static uint64_t rnd(void) {
    seed ^= seed << 13;
    seed ^= seed >> 7;
    seed ^= seed << 17;
    return seed;
}
static int64_t below(int64_t n) { return (int64_t)(rnd() % (uint64_t)n); }

/* --------------------------------------------------------------------------------- allocator */

static void fill(unsigned char *p, size_t n, unsigned tag) {
    for (size_t i = 0; i < n; i++) p[i] = (unsigned char)(tag + i * 7);
}
static bool filled(const unsigned char *p, size_t n, unsigned tag) {
    for (size_t i = 0; i < n; i++)
        if (p[i] != (unsigned char)(tag + i * 7)) return false;
    return true;
}

static size_t heap_bytes(void) {
#if defined(WR_OWN_HEAP)
    return wr_mem_pages() << 16;
#else
    return 0;
#endif
}

#if defined(WR_OWN_HEAP)
/* Walks the whole (single) region and checks the links and the bins. */
static bool heap_ok(void) {
    if (!wr_heap_end) return true;
    size_t nfree = 0, listed = 0;
    wr_blk *b = wr_heap_last;
    if (b->size) return false;
    while (b->before) {
        wr_blk *p = b->before;
        if (wr_blk_after(p) != b) return false;
        if (wr_blk_is_free(p) && wr_blk_is_free(b)) return false; /* not merged */
        nfree += wr_blk_is_free(p);
        b = p;
    }
    for (unsigned l = 0; l < WR_BLK_LEVELS; l++) {
        for (unsigned s = 0; s < 16; s++) {
            wr_blk *f = wr_bins[l][s];
            if (!f != !(wr_bin_steps[l] >> s & 1)) return false;
            for (; f; f = f->next, listed++)
                if (!wr_blk_is_free(f)) return false;
        }
        if (!wr_bin_steps[l] != !(wr_bin_levels >> l & 1)) return false;
    }
    return nfree == listed;
}
#else
static bool heap_ok(void) { return true; }
#endif

static size_t random_size(void) {
    switch (below(10)) {
    case 0: return (size_t)below(4000);
    case 1: return (size_t)below(70000);
    case 2: return 0;
    default: return (size_t)below(200);
    }
}

static void test_alloc(void) {
    enum { N = 3000 };
    static struct { unsigned char *p; size_t n; unsigned tag; } a[N];
    bool ok = true;
    /* the inline version with constant sizes */
    void *c1 = wr_alloc(24), *c2 = wr_alloc(24), *c3 = wr_alloc(1024), *c4 = wr_alloc(1);
    CHECK(c1 != c2 && c1 && c2 && c3 && c4);
    memset(c1, 1, 24);
    memset(c2, 2, 24);
    memset(c3, 3, 1024);
    memset(c4, 4, 1);
    CHECK(((char *)c1)[23] == 1 && ((char *)c2)[0] == 2);
    wr_free(c1, 24);
    wr_free(c2, 24);
    wr_free(c3, 1024);
    wr_free(c4, 1);
    wr_free(NULL, 24);
    wr_free(NULL, (size_t)below(30));
#if !defined(WR_LIBC_MALLOC)
    for (size_t s = 0; s <= WR_SMALL_MAX; s++) {
        unsigned c = wr_size_class(s);
        ok = ok && c < WR_CLASS_COUNT && wr_class_size[c] >= s && (c == 0 || wr_class_size[c - 1] < s);
    }
    CHECK(ok);
#endif
    for (int round = 0; round < 200000; round++) {
        int i = (int)below(N);
        if (!a[i].p) {
            a[i].n = random_size();
            a[i].p = (unsigned char *)wr_alloc(a[i].n);
            a[i].tag = (unsigned)rnd();
            ok = ok && ((uintptr_t)a[i].p & 7) == 0;
            fill(a[i].p, a[i].n, a[i].tag);
        } else if (below(4) == 0) {
            size_t n = random_size();
            a[i].p = (unsigned char *)wr_realloc(a[i].p, a[i].n, n);
            ok = ok && filled(a[i].p, n < a[i].n ? n : a[i].n, a[i].tag);
            a[i].n = n;
            fill(a[i].p, n, a[i].tag);
        } else {
            ok = ok && filled(a[i].p, a[i].n, a[i].tag);
            wr_free(a[i].p, a[i].n);
            a[i].p = NULL;
        }
        if (round % 20000 == 0) ok = ok && heap_ok();
    }
    for (int i = 0; i < N; i++) {
        if (!a[i].p) continue;
        ok = ok && filled(a[i].p, a[i].n, a[i].tag);
        wr_free(a[i].p, a[i].n);
        a[i].p = NULL;
    }
    CHECK(ok);
    CHECK(heap_ok());

    /* realloc from nothing, one block growing for a long time */
    unsigned char *g = (unsigned char *)wr_realloc(NULL, 0, 10);
    size_t n = 10;
    fill(g, n, 5);
    while (n < 3000000) {
        size_t m = n + n / 3 + 1;
        g = (unsigned char *)wr_realloc(g, n, m);
        ok = ok && filled(g, n, 5);
        fill(g, m, 5);
        n = m;
    }
    g = (unsigned char *)wr_realloc(g, n, 100);
    CHECK(ok && filled(g, 100, 5));
    wr_free(g, 100);

    /* Long runs with changing sizes must reuse memory. */
    size_t before = heap_bytes();
    for (int phase = 0; phase < 40; phase++) {
        size_t size = (size_t)(16 + phase * 61);
        for (int i = 0; i < N; i++) a[i].p = (unsigned char *)wr_alloc(size);
        for (int i = 0; i < N; i++) wr_free(a[i].p, size);
        for (int i = 0; i < 300; i++) {
            size_t big = (size_t)(5000 + below(300000));
            void *p = wr_alloc(big);
            void *q = wr_alloc(big / 2 + (size_t)i);
            wr_free(p, big);
            wr_free(q, big / 2 + (size_t)i);
        }
    }
    CHECK(heap_ok());
    if (before) CHECK(heap_bytes() - before < 24u << 20);
    for (int i = 0; i < N; i++) a[i].p = NULL;
#if defined(WR_DEBUG)
    CHECK(wr_live_objects == 0);
#endif
}

/* ----------------------------------------------------------------------------------- strings */

/* Slow but obvious versions, to compare with. */
static int64_t naive_find(const wr_str *s, const wr_str *n, int64_t start) {
    int64_t cp = 0;
    for (int64_t i = 0; i <= s->len; i++) {
        if (i < s->len && wr_is_cont(s->data[i])) continue;
        if (cp >= start && i + n->len <= s->len && !memcmp(s->data + i, n->data, (size_t)n->len)) return cp;
        cp++;
    }
    return -1;
}
static int64_t naive_rfind(const wr_str *s, const wr_str *n) {
    int64_t cp = 0, last = -1;
    for (int64_t i = 0; i <= s->len; i++) {
        if (i < s->len && wr_is_cont(s->data[i])) continue;
        if (i + n->len <= s->len && !memcmp(s->data + i, n->data, (size_t)n->len)) last = cp;
        cp++;
    }
    return last;
}

static wr_str *random_str(int64_t max, const char *const *alphabet, int count) {
    wr_str *s = wr_empty;
    for (int64_t n = below(max + 1); n > 0; n--) {
        const char *c = alphabet[below(count)];
        wr_str *t = S(c);
        wr_str_append(&s, t);
        wr_str_release(t);
    }
    return s;
}

static void test_strings(void) {
    wr_str *a = S("abc"), *u = S("h\xC3\xA9llo \xE4\xB8\x96\xE7\x95\x8C \xF0\x9F\x98\x80!");
    WR_LIT(lit, 3, 3, "lit");
    CHECK(wr_empty->len == 0 && (wr_empty->rc & WR_IMMORTAL) && wr_empty->data[0] == 0);
    CHECK(S("") == wr_empty && S(NULL) == wr_empty && S("x") == S("x") && (S("x")->rc & WR_IMMORTAL));
    CHECK(a->len == 3 && a->cps == 3 && a->rc == 1);
    CHECK(u->len == 19 && u->cps == 11);
    for (int i = 0; i < 128; i++) {
        char c = (char)i;
        wr_str *t = wr_str_new(&c, 1);
        CHECK(t->len == 1 && t->cps == 1 && t->data[0] == c && t->data[1] == 0 && t->rc == WR_IMMORTAL);
        CHECK(wr_str_ord(t, 0) == i && wr_str_chr(i, 0) == t);
    }
    wr_str_release(NULL);
    wr_str_release(wr_empty);
    CHECK(wr_str_retain(a)->rc == 2);
    wr_str_release(a);
    CHECK(a->rc == 1);
    CHECK(wr_str_retain(lit)->rc == WR_IMMORTAL);

    /* concatenation */
    IS(wr_str_concat2(a, u), "abch\xC3\xA9llo \xE4\xB8\x96\xE7\x95\x8C \xF0\x9F\x98\x80!");
    CHECK(wr_str_concat2(a, wr_empty) == a && a->rc == 2);
    wr_str_release(a);
    CHECK(wr_str_concat2(wr_empty, a) == a);
    wr_str_release(a);
    IS(wr_str_concat_n(4, (const wr_str *const[]){a, lit, wr_empty, a}), "abclitabc");
    CHECK(wr_str_concat_n(2, (const wr_str *const[]){wr_empty, wr_empty}) == wr_empty);

    /* append */
    wr_str *s = wr_empty;
    wr_str_append(&s, wr_empty);
    CHECK(s == wr_empty);
    wr_str_append(&s, a);
    CHECK(s == a && a->rc == 2);
    wr_str_append(&s, lit);
    CHECK(s != a && a->rc == 1 && is(wr_str_retain(s), "abclit"));
    (void)wr_str_hash(s);
    wr_str_append(&s, s);
    CHECK(s->hash == 0);
    IS(wr_str_retain(s), "abclitabclit");
    wr_str *keep = wr_str_retain(s);
    wr_str_append(&s, u);
    CHECK(keep != s && keep->rc == 1 && keep->len == 12 && s->cps == 23);
    wr_str_append(&s, s);
    CHECK(s->cps == 46 && s->len == 62);
    wr_str_release(s);
    wr_str_release(keep);
    s = wr_str_retain(lit);
    wr_str_append(&s, s);
    IS(s, "litlit");
    s = wr_empty;
    int64_t moves = 0;
    const wr_str *last = NULL;
    for (int i = 0; i < 300000; i++) {
        wr_str_append(&s, wr_str_chr('a' + i % 26, 0));
        moves += s != last;
        last = s;
    }
    CHECK(s->len == 300000 && s->cps == 300000 && moves < 40);
    bool ok = true;
    for (int i = 0; i < 300000; i++) ok = ok && s->data[i] == 'a' + i % 26;
    CHECK(ok);
    wr_str_append(&s, s);
    CHECK(s->len == 600000 && s->data[300001] == 'b');
    wr_str_release(s);

    /* comparison and hashes */
    wr_str *a2 = S("abc"), *ab = S("ab"), *abd = S("abd"), *hi = S("\xF0\x9F\x98\x80"), *bmp = S("\xEF\xBF\xBD");
    CHECK(wr_str_eq(a, a) && wr_str_eq(a, a2) && !wr_str_eq(a, ab) && !wr_str_eq(a, abd));
    CHECK(wr_str_hash(a) == wr_str_hash(a2) && wr_str_hash(a) != wr_str_hash(abd) && wr_str_hash(wr_empty) != 0);
    CHECK(a->hash == wr_str_hash(a) && wr_str_eq(a, a2) && !wr_str_eq(a, abd));
    CHECK(wr_str_cmp(a, a2) == 0 && wr_str_cmp(ab, a) == -1 && wr_str_cmp(a, ab) == 1 && wr_str_cmp(a, abd) == -1);
    CHECK(wr_str_cmp(bmp, hi) == -1 && wr_str_cmp(hi, bmp) == 1 && wr_str_cmp(wr_empty, a) == -1);
    wr_str_release(a2);
    wr_str_release(ab);
    wr_str_release(abd);
    wr_str_release(hi);
    wr_str_release(bmp);
    /* Strings that differ in one place must not collide often. */
    static uint32_t hashes[20000];
    int same = 0;
    for (int i = 0; i < 20000; i++) {
        char buf[32];
        int n = wr_fmt_i64(buf, i * 7);
        wr_str *t = wr_str_new(buf, n);
        hashes[wr_str_hash(t) % 20000]++;
        wr_str_release(t);
    }
    for (int i = 0; i < 20000; i++) same += hashes[i] == 0;
    CHECK(same > 6000 && same < 8700); /* random: 20000 / e = 7358 */

    /* indexing */
    IS(wr_str_index(a, 0, 0), "a");
    IS(wr_str_index(a, -1, 0), "c");
    IS(wr_str_index(u, 1, 0), "\xC3\xA9");
    IS(wr_str_index(u, 6, 0), "\xE4\xB8\x96");
    IS(wr_str_index(u, -2, 0), "\xF0\x9F\x98\x80");
    IS(wr_str_index(u, 10, 0), "!");
    CHECK(wr_str_ord(wr_str_index(u, -1, 0), 0) == '!');

    /* slices */
    IS(wr_str_slice(a, 0, 2), "ab");
    IS(wr_str_slice(a, -2, 100), "bc");
    IS(wr_str_slice(a, 2, 1), "");
    IS(wr_str_slice(a, -100, -1), "ab");
    IS(wr_str_slice(a, 5, 9), "");
    IS(wr_str_slice(a, INT64_MIN, INT64_MAX), "abc");
    IS(wr_str_slice(a, INT64_MAX, INT64_MIN), "");
    IS(wr_str_slice(u, 1, 7), "\xC3\xA9llo \xE4\xB8\x96");
    IS(wr_str_slice(u, -3, INT64_MAX), " \xF0\x9F\x98\x80!");
    IS(wr_str_slice(u, 2, 5), "llo");
    CHECK(wr_str_slice(a, 0, 3) == a);
    wr_str_release(a);

    /* iteration by offset */
    int64_t off = 0, count = 0;
    s = wr_empty;
    while (off < wr_str_off_end(u)) {
        wr_str *c = wr_str_off_char(u, off);
        CHECK(c->cps == 1);
        wr_str_append(&s, c);
        wr_str_release(c);
        off = wr_str_off_next(u, off);
        count++;
    }
    CHECK(count == u->cps && wr_str_eq(s, u));
    wr_str_release(s);

    /* everything that depends on positions, against slow versions */
    static const char *const abc[] = {"a", "b", "a", "\xC3\xA9", "\xE4\xB8\x96", "\xF0\x9F\x98\x80", "aab", "0123456789"};
    static const int kinds[] = {3, 6, 8, 1};
    for (int round = 0; round < 6000; round++) {
        int kind = kinds[round % 4];
        wr_str *t = random_str(round % 50 == 0 ? 400 : 40, abc, kind), *n = random_str(4, abc, kind);
        int64_t start = below(t->cps + 3), n1 = naive_find(t, n, start), n2 = naive_rfind(t, n);
        int64_t f = wr_str_find(t, n, start), r = wr_str_rfind(t, n);
        if (f != n1 || r != n2) {
            CHECK(!"find or rfind");
            break;
        }
        for (int k = 0; t->cps && k < 30; k++) {
            int64_t i = below(t->cps), j = below(t->cps + 1), o = 0;
            for (int64_t m = 0; m < i; m++) o = wr_str_off_next(t, o);
            wr_str *c = wr_str_index(t, i, 0), *d = wr_str_off_char(t, o), *sl = wr_str_slice(t, i, j);
            bool good = wr_str_eq(c, d) && sl->cps == (j > i ? j - i : 0) && wr_utf8_count(sl->data, sl->len) == sl->cps &&
                        !memcmp(sl->data, t->data + o, (size_t)sl->len);
            wr_str_release(c);
            wr_str_release(d);
            wr_str_release(sl);
            if (!good) {
                CHECK(!"index or slice");
                break;
            }
        }
        wr_str_release(t);
        wr_str_release(n);
    }
    CHECK(wr_str_find(a, wr_empty, 0) == 0 && wr_str_find(a, wr_empty, 3) == 3 && wr_str_find(a, wr_empty, 4) == -1);
    CHECK(wr_str_find(a, lit, 0) == -1 && wr_str_find(u, S("!"), 0) == 10 && wr_str_find(u, S("!"), -1) == 10);
    CHECK(wr_str_find(a, S("a"), -2) == -1 && wr_str_find(a, S("a"), -50) == 0);
    CHECK(wr_str_rfind(a, wr_empty) == 3 && wr_str_rfind(a, S("c")) == 2 && wr_str_rfind(wr_empty, S("c")) == -1);
    /* The worst case for simple searches must stay linear. */
    wr_str *x = wr_str_repeat(S("a"), 200000), *y = wr_str_repeat(S("a"), 50000), *z = wr_empty;
    wr_str_append(&y, S("b"));
    wr_str_append(&z, S("b"));
    for (int i = 0; i < 4; i++) wr_str_append(&z, x);
    double t0 = wr_time_mono();
    CHECK(wr_str_find(x, y, 0) == -1 && wr_str_rfind(x, y) == -1 && wr_str_find(z, y, 0) == -1 && wr_str_rfind(z, y) == -1);
    CHECK(wr_time_mono() - t0 < 2);
    wr_str_release(x);
    wr_str_release(y);
    wr_str_release(z);
    /* s[i] in a loop over a long non-ASCII string, forwards, backwards and jumping */
    x = wr_str_repeat(S("a"), 30000);
    wr_str_append(&x, u);
    wr_str_append(&x, x);
    t0 = wr_time_mono();
    ok = true;
    for (int64_t i = 0; i < x->cps; i++) {
        wr_str *c = wr_str_index(x, i, 0);
        ok = ok && c->cps == 1;
        wr_str_release(c);
    }
    for (int64_t i = x->cps; i-- > 0;) {
        wr_str *c = wr_str_index(x, i, 0);
        ok = ok && c->cps == 1;
        wr_str_release(c);
    }
    CHECK(ok && wr_time_mono() - t0 < 2);
    wr_str_release(x);

    /* replace */
    wr_str *t = S("a-b--c-");
    IS(wr_str_replace(t, S("-"), wr_empty), "abc");
    IS(wr_str_replace(t, S("-"), lit), "alitblitlitclit");
    IS(wr_str_replace(t, S("-"), S("+")), "a+b++c+");
    wr_str *dd = S("--");
    wr_str *ee = S("\xC3\xA9");
    IS(wr_str_replace(t, dd, ee), "a-b\xC3\xA9" "c-");
    wr_str_release(ee);
    CHECK(wr_str_replace(t, wr_empty, lit) == t && wr_str_replace(t, lit, dd) == t && t->rc == 3);
    wr_str_release(t);
    wr_str_release(t);
    IS(wr_str_replace(t, t, wr_empty), "");
    wr_str_release(t);
    t = S("aaaa");
    wr_str *aa = S("aa");
    IS(wr_str_replace(t, aa, S("a")), "aa");
    wr_str_release(t);
    wr_str_release(aa);

    /* case: only ASCII letters change */
    t = S("Az[`{@09\xC3\xA9 \xC3\x89 ZaZzAy");
    IS(wr_str_upper(t), "AZ[`{@09\xC3\xA9 \xC3\x89 ZAZZAY");
    IS(wr_str_lower(t), "az[`{@09\xC3\xA9 \xC3\x89 zazzay");
    wr_str_release(t);
    CHECK(wr_str_lower(a) == a && wr_str_upper(wr_empty) == wr_empty);
    wr_str_release(a);

    /* strip */
    wr_str *ws = S(" \t\n"), *odd = S("\xC3\xA9x");
    t = S(" \t a b\n");
    IS(wr_str_strip(t, ws, 3), "a b");
    IS(wr_str_strip(t, ws, 1), "a b\n");
    IS(wr_str_strip(t, ws, 2), " \t a b");
    wr_str_release(t);
    IS(wr_str_strip(ws, ws, 3), "");
    IS(wr_str_strip(ws, ws, 1), "");
    IS(wr_str_strip(ws, ws, 2), "");
    CHECK(wr_str_strip(a, ws, 3) == a && wr_str_strip(a, wr_empty, 3) == a);
    wr_str_release(a);
    wr_str_release(a);
    t = S("\xC3\xA9x\xC3\xA8\xC3\xA9xx\xC3\xA9");
    IS(wr_str_strip(t, odd, 3), "\xC3\xA8");
    wr_str_release(t);
    wr_str_release(odd);
    wr_str_release(ws);

    CHECK(wr_str_starts_with(u, S("h")) && !wr_str_starts_with(a, u) && wr_str_starts_with(a, wr_empty));
    CHECK(wr_str_ends_with(u, S("!")) && !wr_str_ends_with(a, u) && wr_str_ends_with(a, wr_empty) && wr_str_ends_with(a, a));

    IS(wr_str_repeat(a, 3), "abcabcabc");
    IS(wr_str_repeat(a, 7), "abcabcabcabcabcabcabc");
    IS(wr_str_repeat(S("-"), 5), "-----");
    IS(wr_str_repeat(a, 0), "");
    IS(wr_str_repeat(a, INT64_MIN), "");
    IS(wr_str_repeat(wr_empty, INT64_MAX), "");
    CHECK(wr_str_repeat(a, 1) == a);
    wr_str_release(a);
    t = wr_str_repeat(u, 1000);
    CHECK(t->len == 19000 && t->cps == 11000);
    wr_str_release(t);

    CHECK(wr_str_ord(dd->cps == 1 ? dd : lit->cps == 1 ? lit : S("~"), 0) == '~');
    static const int32_t cps[] = {0x7F, 0x80, 0x7FF, 0x800, 0xD7FF, 0xE000, 0xFFFF, 0x10000, 0x1F600, 0x10FFFF};
    for (int i = 0; i < 10; i++) {
        t = wr_str_chr(cps[i], 0);
        CHECK(t->cps == 1 && wr_str_ord(t, 0) == cps[i]);
        wr_str *v = wr_str_from_cstr(t->data);
        CHECK(wr_str_eq(t, v));
        wr_str_release(v);
        wr_str_release(t);
    }

    /* split and join */
    wr_str *comma = S(","), *text = S(",a,,\xC3\xA9,"), *part, *parts[8];
    off = count = 0;
    while ((part = wr_str_split_next(text, comma, &off))) parts[count++] = part;
    CHECK(count == 5 && off == -1 && wr_str_split_next(text, comma, &off) == NULL);
    IS(wr_str_join(comma, parts, count), ",a,,\xC3\xA9,");
    IS(wr_str_join(wr_empty, parts, count), "a\xC3\xA9");
    IS(wr_str_join(lit, parts, 2), "lita");
    CHECK(wr_str_join(comma, parts, 0) == wr_empty && wr_str_join(comma, parts, 1) == wr_empty);
    while (count) wr_str_release(parts[--count]);
    wr_str_release(text);
    off = 0;
    part = wr_str_split_next(wr_empty, comma, &off);
    CHECK(part == wr_empty && off == -1);
    off = 0;
    part = wr_str_split_next(a, dd, &off);
    CHECK(part == a && off == -1);
    wr_str_release(part);
    wr_str_release(dd);
    text = S("  a \t\r\n\v\f bc\xC2\xA0" "d ");
    off = count = 0;
    while ((part = wr_str_split_ws_next(text, &off))) parts[count++] = part;
    CHECK(count == 3 && is(parts[0], "a") && is(parts[1], "bc") && is(parts[2], "d"));
    wr_str_release(text);
    /* U+2003, U+200B (no white space), U+3000 U+2028, U+001C U+0085, U+1680 */
    text = S("\xE2\x80\x83" "a\xE2\x80\x8B" "b\xE3\x80\x80\xE2\x80\xA8" "c\x1C\xC2\x85" "d\xE1\x9A\x80");
    off = count = 0;
    while ((part = wr_str_split_ws_next(text, &off))) parts[count++] = part;
    CHECK(count == 3 && is(parts[0], "a\xE2\x80\x8B" "b") && is(parts[1], "c") && is(parts[2], "d"));
    wr_str_release(text);
    text = S("end");
    off = 0;
    IS(wr_str_split_ws_next(text, &off), "end");
    CHECK(wr_str_split_ws_next(text, &off) == NULL);
    wr_str_release(text);
    off = 0;
    CHECK(wr_str_split_ws_next(wr_empty, &off) == NULL);

    /* invalid UTF-8: one U+FFFD for each longest prefix of a valid sequence, as in every browser */
#define FFFD "\xEF\xBF\xBD"
    IS(S("a\xFF" "b"), "a" FFFD "b");
    IS(S("\xC3"), FFFD);
    IS(S("\xC0\xAF"), FFFD FFFD);
    IS(S("\xE4\xB8" "x"), FFFD "x");
    IS(S("\xED\xA0\x80"), FFFD FFFD FFFD);
    IS(S("\xF0\x9F\x98" "\xF0\x9F\x98\x80"), FFFD "\xF0\x9F\x98\x80");
    IS(S("\xF4\x90\x80\x80"), FFFD FFFD FFFD FFFD);
    IS(S("\xE0\x9F\xBF"), FFFD FFFD FFFD);
    IS(S("\xF0\x8F\xBF\xBF"), FFFD FFFD FFFD FFFD);
    IS(S("\xF5\x80"), FFFD FFFD);
    IS(S("0123456789abcdef\x80"), "0123456789abcdef" FFFD);
    t = wr_str_from_bytes("a\0b", 3);
    CHECK(t->len == 3 && t->cps == 3 && wr_str_ord(wr_str_index(t, 1, 0), 0) == 0);
    wr_str_release(t);

    wr_str_release(u);
    wr_str_release(a);
}

/* ----------------------------------------------------------------------------------- numbers */

static bool int_is(const char *text, bool good, int64_t want) {
    wr_str *s = S(text);
    int64_t v = 0;
    bool ok = wr_parse_int(s, &v);
    wr_str_release(s);
    return ok == good && (!ok || v == want);
}
static bool float_is(const char *text, double want) {
    wr_str *s = S(text);
    double v = 0;
    bool ok = wr_parse_float(s, &v);
    wr_str_release(s);
    return ok && wr_f64_bits(v) == wr_f64_bits(want);
}

/* Generated code checks multiplications this way; on wasm the runtime has to supply a helper function. */
static bool mul_is(volatile int64_t a, volatile int64_t b, bool overflow, int64_t want) {
    int64_t v;
    return __builtin_mul_overflow(a, b, &v) == overflow && v == want;
}
static void test_multiplication(void) {
    CHECK(mul_is(3, -4, false, -12) && mul_is(0, INT64_MIN, false, 0) && mul_is(-1, INT64_MAX, false, -INT64_MAX));
    CHECK(mul_is(INT64_MIN, 1, false, INT64_MIN) && mul_is(INT64_MIN, -1, true, INT64_MIN) && mul_is(INT64_MIN, 2, true, 0));
    CHECK(mul_is(3037000499, 3037000499, false, 9223372030926249001) && mul_is(3037000500, 3037000500, true, -9223372036709301616));
    CHECK(mul_is(1ll << 32, 1ll << 31, true, INT64_MIN) && mul_is(-(1ll << 32), 1ll << 31, false, INT64_MIN));
    CHECK(mul_is(INT64_MAX, INT64_MAX, true, 1) && mul_is(INT64_MIN, INT64_MIN, true, 0));
    /* against division, for many pairs of all sizes */
    uint64_t r = 88172645463325252u;
    bool ok = true;
    for (int i = 0; i < 200000; i++) {
        r ^= r << 13, r ^= r >> 7, r ^= r << 17;
        volatile int64_t a = (int64_t)r >> (i % 64);
        r ^= r << 13, r ^= r >> 7, r ^= r << 17;
        volatile int64_t b = (int64_t)r >> (i / 64 % 64);
        int64_t v, wrapped = (int64_t)((uint64_t)a * (uint64_t)b);
        bool over = __builtin_mul_overflow(a, b, &v);
        bool want = a != 0 && ((a == -1 && b == INT64_MIN) || (a != -1 && (wrapped / a != b || wrapped % a != 0)));
        ok = ok && v == wrapped && over == want;
    }
    CHECK(ok);
}

static void test_numbers(void) {
    char buf[WR_FLOAT_BUF];
    CHECK(int_is("0", true, 0) && int_is("-0", true, 0) && int_is(" \t42\n", true, 42) && int_is("+7", true, 7));
    CHECK(int_is("9223372036854775807", true, INT64_MAX) && int_is("-9223372036854775808", true, INT64_MIN));
    CHECK(int_is("9223372036854775808", false, 0) && int_is("-9223372036854775809", false, 0));
    CHECK(int_is("99999999999999999999999", false, 0) && int_is("1_000_000", true, 1000000) && int_is("007", true, 7));
    CHECK(int_is("", false, 0) && int_is(" ", false, 0) && int_is("-", false, 0) && int_is("1 2", false, 0));
    CHECK(int_is("_1", false, 0) && int_is("1_", false, 0) && int_is("1__2", false, 0) && int_is("0x10", false, 0));
    CHECK(int_is("1.0", false, 0) && int_is("- 1", false, 0) && int_is("+-1", false, 0) && int_is("-_1", false, 0));

    IS(wr_i64_to_str(0), "0");
    IS(wr_i64_to_str(-1), "-1");
    IS(wr_i64_to_str(10), "10");
    IS(wr_i64_to_str(99), "99");
    IS(wr_i64_to_str(100), "100");
    IS(wr_i64_to_str(1234567), "1234567");
    IS(wr_i64_to_str(INT64_MIN), "-9223372036854775808");
    IS(wr_i64_to_str(INT64_MAX), "9223372036854775807");
    IS(wr_u64_to_str(UINT64_MAX), "18446744073709551615");
    CHECK(wr_fmt_i64(buf, -45) == 3 && !memcmp(buf, "-45", 3) && wr_fmt_u64(buf, 7) == 1 && buf[0] == '7');
    CHECK(wr_bool_to_str(true)->len == 4 && wr_bool_to_str(false)->len == 5 && wr_bool_to_str(true)->rc == WR_IMMORTAL);
    IS(wr_bool_to_str(true), "true");
    IS(wr_bool_to_str(false), "false");

    IS(wr_f64_to_str(0.1), "0.1");
    IS(wr_f64_to_str(1), "1.0");
    IS(wr_f64_to_str(-0.0), "-0.0");
    IS(wr_f64_to_str(1e16), "1e+16");
    IS(wr_f64_to_str(9999999999999998.0), "9999999999999998.0");
    IS(wr_f64_to_str(123456789012345680.0), "1.2345678901234568e+17");
    IS(wr_f64_to_str(0.0001), "0.0001");
    IS(wr_f64_to_str(0.00001), "1e-05");
    IS(wr_f64_to_str(0.30000000000000004), "0.30000000000000004");
    IS(wr_f64_to_str(5e-324), "5e-324");
    IS(wr_f64_to_str(1.7976931348623157e308), "1.7976931348623157e+308");
    IS(wr_f64_to_str(-2.2250738585072014e-308), "-2.2250738585072014e-308");
    IS(wr_f64_to_str(9007199254740993.0), "9007199254740992.0");
    IS(wr_f64_to_str(1e22), "1e+22");
    IS(wr_f64_to_str(__builtin_inf()), "inf");
    IS(wr_f64_to_str(-__builtin_inf()), "-inf");
    IS(wr_f64_to_str(__builtin_nan("")), "nan");
    IS(wr_f64_to_str(-__builtin_nan("")), "nan");
    IS(wr_f32_to_str(0.1f), "0.1");
    IS(wr_f32_to_str(16777216.0f), "16777216.0");
    IS(wr_f32_to_str(3.4028235e38f), "3.4028235e+38");
    IS(wr_f32_to_str(1e-45f), "1e-45");
    IS(wr_f32_to_str(-1.17549435e-38f), "-1.1754944e-38");
    IS(wr_f32_to_str(-2.0f), "-2.0");
    IS(wr_f32_to_str((float)__builtin_inf()), "inf");
    /* round trip over random patterns */
    bool ok = true;
    for (int i = 0; i < 200000; i++) {
        double v = wr_f64_from_bits(rnd()), w = 0;
        if (v != v || v - v != 0) continue;
        int n = wr_fmt_f64(buf, v);
        ok = ok && n <= 24;
        wr_str *s = wr_str_new(buf, n);
        ok = ok && wr_parse_float(s, &w) && wr_f64_bits(v) == wr_f64_bits(w);
        wr_str_release(s);
        uint32_t b = (uint32_t)rnd();
        float f;
        memcpy(&f, &b, 4);
        if (f != f || f - f != 0) continue;
        s = wr_f32_to_str(f);
        ok = ok && s->len <= 23 && wr_parse_float(s, &w) && (float)w == f;
        wr_str_release(s);
    }
    CHECK(ok);

    IS(wr_f64_to_fixed(1.005, 2), "1.00");
    IS(wr_f64_to_fixed(0.125, 2), "0.12");
    IS(wr_f64_to_fixed(0.375, 2), "0.38");
    IS(wr_f64_to_fixed(2.5, 0), "2");
    IS(wr_f64_to_fixed(3.5, 0), "4");
    IS(wr_f64_to_fixed(-0.001, 2), "-0.00");
    IS(wr_f64_to_fixed(9.999, 2), "10.00");
    IS(wr_f64_to_fixed(1e22, 1), "10000000000000000000000.0");
    IS(wr_f64_to_fixed(0.1, 30), "0.100000000000000005551115123126");
    IS(wr_f64_to_fixed(1.0 / 3, 25), "0.3333333333333333148296163");
    IS(wr_f64_to_fixed(1e100, 0),
       "10000000000000000159028911097599180468360808563945281389781327557747838772170381060813469985856815104");
    IS(wr_f64_to_fixed(0.5, -3), "0");
    IS(wr_f64_to_fixed(__builtin_inf(), 2), "inf");
    IS(wr_f64_to_fixed(__builtin_nan(""), 2), "nan");
    wr_str *s = wr_f64_to_fixed(1.7976931348623157e308, 400);
    CHECK(s->len == 309 + 401);
    wr_str_release(s);
    s = wr_f64_to_fixed(5e-324, 1100);
    CHECK(s->len == 1102 && s->data[1101] == '0' && s->data[325] == '4');
    wr_str_release(s);

    CHECK(float_is("1.5", 1.5) && float_is("-1e3", -1000) && float_is(".5", 0.5) && float_is("5.", 5) && float_is(" 2 ", 2));
    CHECK(float_is("1e400", __builtin_inf()) && float_is("-1e-400", -0.0) && float_is("INF", __builtin_inf()));
    CHECK(float_is("9007199254740993", 9007199254740992.0) && float_is("9007199254740993.0000000000001", 9007199254740994.0));
    CHECK(float_is("2.4703282292062327208e-324", 0) && float_is("2.4703282292062328e-324", 5e-324));
    CHECK(float_is("1.7976931348623158079e308", 1.7976931348623157e308) && float_is("1.7976931348623159e308", __builtin_inf()));
    CHECK(float_is("1_000.5", 1000.5) && float_is("-1_0.2_5e-1", -1.025) && float_is(" 1_0 ", 10));
    double v;
    wr_str *nan = S("nan");
    CHECK(wr_parse_float(nan, &v) && v != v);
    wr_str_release(nan);
    static const char *const bad[] = {"", ".", "e5", "1e", "1e+", "--1", "1.2.3", "1x", "in", "+", "1 2",
                                     "_1.5", "1_.5", "1._5", "1.5_", "1__0.5", "1e1_0", "1_e5", "in_f", "_"};
    for (int i = 0; i < (int)(sizeof bad / sizeof *bad); i++) {
        s = S(bad[i]);
        CHECK(!wr_parse_float(s, &v));
        wr_str_release(s);
    }

    /* hashes */
    int64_t all = 0, any = 0;
    ok = true;
    for (int i = 0; i < 10000; i++) {
        int64_t h = wr_hash_i64(i), g = wr_hash_f64(i), c = wr_hash_combine(h, g);
        ok = ok && h >= 0 && h < 1ll << 53 && g >= 0 && g < 1ll << 53 && c >= 0 && c < 1ll << 53;
        all += h & 1;
        any |= h;
    }
    CHECK(ok && all > 4500 && all < 5500 && any == (1ll << 53) - 1);
    CHECK(wr_hash_f64(0.0) == wr_hash_f64(-0.0) && wr_hash_f64(__builtin_nan("")) == wr_hash_f64(-__builtin_nan("")));
    CHECK(wr_hash_combine(1, 2) != wr_hash_combine(2, 1));
}

static bool close_to(double a, double b) { return wr_fabs(a - b) <= 1e-14 * (1 + wr_fabs(b)); }

static void test_math(void) {
#if !defined(WEAR_KILAT_LIBC_H) /* kilat_libc.h comes without libm */
    CHECK(wr_sin(0) == 0 && close_to(wr_sin(1), 0.8414709848078965) && close_to(wr_cos(1), 0.5403023058681398));
    CHECK(close_to(wr_tan(1), 1.5574077246549023) && close_to(wr_asin(1), 1.5707963267948966) && wr_acos(1) == 0);
    CHECK(close_to(wr_atan(1), 0.7853981633974483) && close_to(wr_sinh(1), 1.1752011936438014));
    CHECK(close_to(wr_cosh(1), 1.5430806348152437) && close_to(wr_tanh(1), 0.7615941559557649));
    CHECK(close_to(wr_exp(1), 2.718281828459045) && wr_log(1) == 0 && wr_log2(8) == 3 && close_to(wr_log10(1000), 3));
    CHECK(close_to(wr_atan2(1, -1), 2.356194490192345) && wr_pow(2, 10) == 1024 && wr_pow(1, __builtin_nan("")) == 1);
    CHECK(wr_pow(-1, __builtin_inf()) == 1 && wr_pow(1, -__builtin_inf()) == 1 && wr_pow(4, 0.5) == 2);
#endif
    CHECK(wr_fmod(7, 3) == 1 && wr_fmod(-7, 3) == -1 && wr_fmod(7, -3) == 1 && wr_fmod(5.5, 2) == 1.5);
    CHECK(wr_fmod(1e300, 7) == 1 && wr_fmod(1, __builtin_inf()) == 1 && wr_fmod(5e-324, 2.2250738585072014e-308) == 5e-324);
    CHECK(wr_fmod(1.7976931348623157e308, 5e-324) == 0 && wr_fmod(0.3, 0.1) == 0.09999999999999998);
    CHECK(wr_fmod(6, 3) == 0 && wr_f64_bits(wr_fmod(-6, 3)) == 1ull << 63 && wr_fmod(3e-310, 1e-310) == 0.0);
    CHECK(wr_fmod(1, 0) != wr_fmod(1, 0) && wr_fmod(__builtin_inf(), 2) != wr_fmod(__builtin_inf(), 2));
#if defined(WR_TEST_FMOD) && !defined(WEAR_KILAT_LIBC_H)
    for (int i = 0; i < 2000000; i++) {
        double a = wr_f64_from_bits(rnd()), b = wr_f64_from_bits(rnd() & (i & 1 ? ~0ull : ~(0x7Full << 56))), r = wr_fmod(a, b), f = fmod(a, b);
        if (wr_f64_bits(r) != wr_f64_bits(f) && !(r != r && f != f)) {
            CHECK(!"fmod");
            break;
        }
    }
#endif
    CHECK(wr_round_even(0.5) == 0 && wr_round_even(1.5) == 2 && wr_round_even(-2.5) == -2 && wr_round_even(2.6) == 3);
    CHECK(wr_sqrt(9) == 3 && wr_floor(-1.5) == -2 && wr_ceil(-1.5) == -1 && wr_trunc(-1.5) == -1 && wr_fabs(-2) == 2);
}

/* ------------------------------------------------------------------------------------ system */

#if defined(WR_WASM)
static int strcmp(const char *a, const char *b) {
    while (*a && *a == *b) a++, b++;
    return *a - *b;
}
#endif

static wr_str *in_tmp(const char *name) {
    wr_str *key = S("WR_TEST_TMP"), *dir = wr_env(key), *n = S(name), *slash = S("/");
    if (!dir) dir = S(".");
    wr_str *r = wr_str_concat_n(3, (const wr_str *const[]){dir, slash, n});
    wr_str_release(key);
    wr_str_release(dir);
    wr_str_release(n);
    return r;
}

static void test_system(void) {
    wr_str *none = S("WR_TEST_NOT_SET"), *home = S("WR_TEST_ENV"), *v = wr_env(home);
    CHECK(wr_env(none) == NULL);
    if (v) IS(v, "h\xC3\xA9");
    wr_str_release(none);
    wr_str_release(home);

    double now = wr_time_now(), mono = wr_time_mono();
    CHECK(now > 1.7e9 && now < 1e10);
    wr_sleep(0.02);
    wr_sleep(-1);
    wr_sleep(__builtin_nan(""));
    double d = wr_time_mono() - mono;
    CHECK(d >= 0.015 && d < 5);
    int64_t e1 = wr_entropy(), e2 = wr_entropy(), e3 = wr_entropy();
    CHECK(e1 >= 0 && e1 <= UINT32_MAX && (e1 != e2 || e2 != e3));

    /* files; the directory is empty at the start */
    wr_str *dir = in_tmp("a/b\xC3\xA9/c"), *file = in_tmp("a/b\xC3\xA9/c/file.txt"), *up = in_tmp("a/b\xC3\xA9");
    if (!wr_make_dir(dir)) {
        put("no file system: skipped\n");
    } else {
        wr_str *text = S("line 1\nh\xC3\xA9\n"), *more = S("more"), *nul = wr_str_new("x\0y", 3), *r;
        CHECK(wr_make_dir(dir) && wr_file_exists(dir) && !wr_file_exists(file) && wr_read_file(file) == NULL && wr_file_error() == 2);
        CHECK(wr_write_file(file, text, 0) && wr_file_exists(file));
        IS(wr_read_file(file), "line 1\nh\xC3\xA9\n");
        CHECK(wr_write_file(file, more, 1));
        IS(wr_read_file(file), "line 1\nh\xC3\xA9\nmore");
        CHECK(wr_write_file(file, more, 0));
        IS(wr_read_file(file), "more");
        CHECK(wr_write_file(file, wr_empty, 0));
        IS(wr_read_file(file), "");
        CHECK(!wr_write_file(file, more, 2) && wr_file_error() == 17);
        CHECK(wr_read_file(nul) == NULL && wr_file_error() == 22 && wr_read_file(dir) == NULL && wr_file_error() != 22);
        CHECK(!wr_make_dir(file) && wr_read_file(dir) == NULL && !wr_write_file(dir, more, 0));
        CHECK(!wr_write_file(nul, more, 0) && wr_read_file(nul) == NULL && !wr_file_exists(nul) && !wr_make_dir(nul));
        CHECK(!wr_file_exists(wr_empty) && !wr_make_dir(wr_empty) && wr_list_dir_joined(wr_empty) == NULL);
        wr_str *big = wr_str_repeat(text, 50000);
        CHECK(wr_write_file(file, big, 0));
        r = wr_read_file(file);
        CHECK(r && wr_str_eq(r, big) && r->cps == big->cps);
        wr_str_release(r);
        wr_str_release(big);

        static const char *const names[] = {"b.txt", "a b", "\xC3\xA9", "Z", "\xF0\x9F\x98\x80", "\xEF\xBF\xBD"};
        for (int i = 0; i < 6; i++) {
            wr_str *n = S(names[i]), *slash = S("/"), *p = wr_str_concat_n(3, (const wr_str *const[]){dir, slash, n});
            CHECK(wr_write_file(p, more, 0));
            wr_str_release(p);
            wr_str_release(n);
        }
        wr_str *list = wr_list_dir_joined(dir);
        static const char *const sorted[] = {"Z", "a b", "b.txt", "file.txt", "\xC3\xA9", "\xEF\xBF\xBD", "\xF0\x9F\x98\x80"};
        int64_t off = 0;
        for (int i = 0; i < 7 && list; i++) IS(wr_names_next(list, &off), sorted[i]);
        CHECK(list && wr_names_next(list, &off) == NULL);
        for (off = 0; list;) {
            wr_str *n = wr_names_next(list, &off);
            if (!n) break;
            wr_str *slash = S("/"), *p = wr_str_concat_n(3, (const wr_str *const[]){dir, slash, n});
            CHECK(wr_remove_file(p) && !wr_file_exists(p) && !wr_remove_file(p));
            wr_str_release(p);
            wr_str_release(n);
        }
        wr_str_release(list);
        CHECK(wr_list_dir_joined(dir) == wr_empty && wr_list_dir_joined(file) == NULL);
        off = 0;
        CHECK(wr_names_next(wr_empty, &off) == NULL);
        IS(wr_list_dir_joined(up), "c");
        CHECK(!wr_remove_file(dir));
        wr_str_release(text);
        wr_str_release(more);
        wr_str_release(nul);
    }
    wr_str_release(dir);
    wr_str_release(file);
    wr_str_release(up);
}

/* ------------------------------------------------------------------------------------- modes */

static int64_t recurse(int64_t n) {
    volatile char pad[64];
    pad[n & 63] = 1;
    return n == 0 ? 0 : recurse(n - 1) + pad[n & 63];
}

#if defined(_WIN32)
/* The stack of a thread ends with a page that reports an overflow. Windows moves it down as the stack grows, so there
 * is room for the report. wine 9 has it at the very end from the start, and little is left then: this puts it where
 * Windows would have it. (In Windows it does nothing, because the memory there is not in use yet.) */
static void move_guard_page(void) {
    typedef BOOL(WINAPI * protect_fn)(LPVOID, SIZE_T, DWORD, LPDWORD);
    protect_fn protect = (protect_fn)(void *)GetProcAddress(GetModuleHandleW(L"kernel32.dll"), "VirtualProtect");
    MEMORY_BASIC_INFORMATION stack;
    DWORD old;
    if (VirtualQuery(&stack, &stack, sizeof stack))
        protect((char *)stack.AllocationBase + 256 * 1024, 4096, 4 /* PAGE_READWRITE */ | 0x100 /* PAGE_GUARD */, &old);
}
#else
static void move_guard_page(void) {}
#endif

static int mode(wr_str *m) {
#define MODE(name) (!strcmp(m->data, name))
    wr_str *a1 = wr_arg_count() > 1 ? wr_arg_at(1) : wr_empty;
    if (MODE("args")) {
        for (int64_t i = 1; i < wr_arg_count(); i++) {
            wr_str *s = wr_arg_at(i);
            wr_write_str(1, s);
            put("|");
            wr_str_release(s);
        }
    } else if (MODE("lines")) { /* copies stdin with the length of every line */
        for (wr_str *s; (s = wr_read_line(false)); wr_str_release(s)) {
            put_i(s->cps);
            put(":");
            wr_write_str(1, s);
            put("\n");
        }
        CHECK(wr_read_line(false) == NULL);
    } else if (MODE("write")) {
        wr_write_i64(1, -5);
        put(" ");
        wr_write_u64(1, UINT64_MAX);
        put(" ");
        wr_write_f64(1, 1.5);
        put(" ");
        wr_write_f32(1, 0.1f);
        wr_write(2, "err ", 4);
        wr_write_f64(2, 0.25);
        wr_write_i64(2, 7);
        put("\n");
        wr_flush();
        wr_flush();
    } else if (MODE("many")) { /* more than the buffer, in pieces of all sizes */
        wr_str *s = wr_str_repeat(S("x"), 70000);
        for (wr_len n = 0; n < 70000; n += 977) {
            wr_write(1, s->data, n);
            put("\n");
        }
        wr_str_release(s);
    } else if (MODE("panic")) {
        put("before");
        wr_panic("some text", WR_LOC(1, 42));
    } else if (MODE("panic0")) {
        wr_panic("no place", 0);
    } else if (MODE("index")) {
        wr_panic_index(-7, 3, WR_LOC(0, 1));
    } else if (MODE("strindex")) {
        wr_str_index(m, 100, WR_LOC(1, 7));
    } else if (MODE("ord")) {
        wr_str_ord(m, WR_LOC(1, 8));
    } else if (MODE("chr")) {
        wr_str_chr(0xD800, WR_LOC(1, 9));
    } else if (MODE("sep")) {
        int64_t off = 0;
        wr_str_split_next(m, wr_empty, &off);
    } else if (MODE("oom")) {
        wr_str_repeat(m, INT64_MAX / 8);
    } else if (MODE("oom2")) {
        wr_str *s = wr_str_repeat(m, 1000);
        for (;;) wr_str_append(&s, s);
    } else if (MODE("exit")) {
        put("bye\n");
        int64_t code = 0;
        wr_parse_int(a1, &code);
        wr_exit(code);
    } else if (MODE("deep")) {
        int64_t n = 0;
        wr_parse_int(a1, &n);
        put("depth ");
        if (wr_arg_count() > 2) move_guard_page();
        put_i(recurse(n));
        put("\n");
    } else if (MODE("leak")) {
        static void *volatile lost;
        lost = wr_alloc(24);
        lost = wr_alloc(5000);
        lost = lost ? NULL : lost;
    } else if (MODE("tty")) { /* the first line must come before the sleep */
        put("first\n");
        wr_sleep(0.3);
        put("second\n");
    } else {
        put("unknown mode\n");
        return 2;
    }
    wr_str_release(a1);
    return failures != 0;
}

#if defined(WR_WASM)
__attribute__((export_name("wr_main"))) void test_main(void);
void test_main(void) {
    int argc = 0;
    char **argv = NULL;
#else
int main(int argc, char **argv) {
#endif
    int status = 0;
    wr_rt_init(argc, argv);
#if defined(WR_TEST_HEAP)
    size_t span = (sim_limit + 1) << 16;
    char *raw = mmap(NULL, span, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS | MAP_NORESERVE, -1, 0);
    if (raw == MAP_FAILED) return 3;
    sim_base = (char *)(((uintptr_t)raw + 65535) & ~(uintptr_t)65535);
    sim_pages = 2;
#endif
    if (wr_arg_count() > 0) {
        wr_str *m = wr_arg_at(0);
        status = mode(m);
        wr_str_release(m);
    } else {
        test_alloc();
        test_strings();
        test_multiplication();
    test_numbers();
        test_math();
        test_system();
#if defined(WR_DEBUG)
        CHECK(wr_live_objects == 0);
#endif
        put_i(checks);
        put(" checks, ");
        put_i(failures);
        put(" failed\n");
        status = failures != 0;
    }
#if defined(WR_WASM)
    if (status) wr_exit(status);
    wr_rt_finish();
#else
    wr_rt_finish();
    return status;
#endif
}
