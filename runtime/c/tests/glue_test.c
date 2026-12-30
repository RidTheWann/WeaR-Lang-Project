/* A hand-written module in the form of docs/spec/WASM_GLUE.md, to test runtime/js/wasm_loader.js without
 * the compiler. Driven by glue_test.mjs. */
#include "../wear_rt.h"
const char *const wr_files[] = {"glue.wr"};

#define EXPORT(name) __attribute__((export_name(name)))
#define IMPORT(name) __attribute__((import_module("env"), import_name(name))) extern

EXPORT("wr_buf_alloc") uint8_t *wr_buf_alloc(int32_t n) { return (uint8_t *)wr_alloc((size_t)n + 1); }
EXPORT("wr_buf_free") void wr_buf_free(uint8_t *p, int32_t n) { wr_free(p, (size_t)n + 1); }
EXPORT("wr_str_make") wr_str *wr_str_make(uint8_t *p, int32_t n) {
    wr_str *s = wr_str_from_bytes((const char *)p, n);
    wr_buf_free(p, n);
    return s;
}
EXPORT("wr_str_drop") void wr_str_drop(wr_str *s) { wr_str_release(s); }

/* A closure that captures one string. */
typedef struct { uint32_t rc; wr_str *name; int64_t calls; } closure;
static int64_t live;
static closure *closure_new(const char *name) {
    closure *c = (closure *)wr_alloc(sizeof *c);
    c->rc = 1;
    c->name = wr_str_from_cstr(name);
    c->calls = 0;
    live++;
    return c;
}
static void closure_release(closure *c) {
    if (--c->rc) return;
    wr_str_release(c->name);
    wr_free(c, sizeof *c);
    live--;
}
EXPORT("wr_closure_drop") void wr_closure_drop(closure *c) { closure_release(c); }

IMPORT("wr_js_drop") void wr_js_drop(int32_t h);
IMPORT("types") int64_t js_types(int64_t a, uint64_t b, int32_t c, uint32_t d, double e, float f, int32_t g, const wr_str *s);
IMPORT("text") wr_str *js_text(int64_t n);
IMPORT("object") int32_t js_object(void);
IMPORT("get") wr_str *js_get(int32_t object, const wr_str *key);
IMPORT("listen") void js_listen(const wr_str *event, closure *c);
IMPORT("unlisten") void js_unlisten(const wr_str *event, closure *c);
IMPORT("call_now") int32_t js_call_now(closure *c, int64_t n);
IMPORT("fails") void js_fails(void);

static void say(const wr_str *s) {
    wr_write_str(1, s);
    wr_write(1, "\n", 1);
}
static void say_i(int64_t v) {
    wr_write_i64(1, v);
    wr_write(1, "\n", 1);
}

/* fn(int, str) -> bool */
EXPORT("wr_call_closure_1") int32_t wr_call_closure_1(closure *c, int64_t n, const wr_str *s) {
    c->calls++;
    wr_write_str(1, c->name);
    wr_write(1, " ", 1);
    wr_write_i64(1, n);
    wr_write(1, " ", 1);
    say(s);
    if (n == -1) wr_panic("in a callback", WR_LOC(0, 5));
    if (n == -2) js_fails();
    if (n == -3) wr_exit(0);
    return c->calls % 2 == 1;
}

EXPORT("add") int64_t add(int64_t a, int64_t b) { return a + b; }
EXPORT("greet") wr_str *greet(const wr_str *who, int32_t loud) {
    WR_LIT(hello, 6, 6, "hello ");
    wr_str *s = wr_str_concat2(hello, who);
    if (!loud) return s;
    wr_str *u = wr_str_upper(s);
    wr_str_release(s);
    return u;
}
EXPORT("same") int32_t same(int32_t h) { return js_object() * 0 + h; }
EXPORT("alive") int64_t alive(void) { return live; }
EXPORT("huge") double huge(uint64_t a, float b, uint32_t c) { return (double)a + (double)b + c; }

static int64_t recurse(int64_t n) {
    volatile int64_t x = n;
    if (n < 0) return x;
    return recurse(n + 1) + x;
}
/* Uses the C stack much faster than the stack of the engine. */
static int64_t recurse_big(int64_t n) {
    volatile char pad[20000];
    if (n < 0) return n;
    pad[n % 20000] = 1;
    return recurse_big(n + 1) + pad[0];
}

EXPORT("wr_main") void wr_main(void) {
    wr_rt_init(0, NULL);
    wr_str *mode = wr_arg_count() ? wr_arg_at(0) : wr_empty;
    WR_LIT(event, 5, 5, "click");
    if (mode->data[0] == 'r') say_i(recurse(0));
    if (mode->data[0] == 'b') say_i(recurse_big(0));
    if (mode->data[0] == 'j') js_fails();
    if (mode->data[0] == 't') __builtin_trap();
    wr_str *s = wr_str_from_cstr("h\xC3\xA9llo \xF0\x9F\x98\x80");
    say_i(js_types(INT64_MIN, UINT64_MAX, -5, 0xFFFFFFFFu, 0.1, 1.5f, 1, s));
    for (int i = 0; i < 3; i++) {
        wr_str *t = js_text(i);
        say(t);
        wr_str_release(t);
    }
    int32_t h = js_object();
    wr_str *v = js_get(h, event);
    say(v);
    wr_str_release(v);
    wr_js_drop(h);
    /* the same closure twice: JavaScript must see one function; each call hands over a reference */
    closure *c = closure_new("once"), *d = closure_new("click");
    c->rc += 2;
    js_listen(event, c);
    js_unlisten(event, c);
    d->rc += 2;
    js_listen(event, d);
    say_i(js_call_now(d, 7));
    closure_release(c);
    closure_release(d);
    wr_str_release(s);
    wr_str_release(mode);
    wr_rt_finish();
}

#include "../wear_rt.c"
