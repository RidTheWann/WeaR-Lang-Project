/* Runtime of programs that the built-in code generator ("Kilat", crates/wear-backend-native) makes.
 *
 * The C backend instantiates the macros of wear_obj.h for every container type. Programs made by Kilat share
 * one compiled runtime, so here one function serves all element types and a small description tells it what the
 * elements are. Behaviour (growth, order, panics, when references are released) is that of wear_obj.h.
 *
 * Included after wear_rt.h and wear_obj.h. Everything else of these two files is used as it is.
 *
 * The data of the program lies at a fixed address and starts with a `wr_program`. Its code follows on the next page.
 * These addresses are the same for all systems, and the runtime lies below.
 */
#ifndef WEAR_KILAT_H
#define WEAR_KILAT_H

#define WRK_DATA_BASE 0x800000

/* ------------------------------------------------------------------ program */

/* One function of the program that is used as a value. */
typedef struct wrk_fn {
    const void *key;    /* closures: their `drop`; other functions: the address of their static wr_closure */
    wr_str *name;       /* its name (Builtin::FnName), NULL: unknown */
    uint32_t held;      /* not 0: offset in the closure of a captured value that has the name instead ... */
    uint8_t held_fn;    /* ... which is a function value (1) or a text (0) */
    uint8_t wrapper;    /* only converts arguments: stands for the function value at offset 24 of the closure */
    uint8_t is_class;   /* makes the objects of a class */
    uint8_t bound;      /* method of the object at offset 24 of the closure */
    uint32_t origin;    /* equal for values that are the same function; 0: only equal to itself */
    int64_t id;         /* Builtin::FnId, 0: none */
    wr_closure *(*make)(void); /* makes the value for an id; NULL: `key` is the value */
} wrk_fn;

typedef struct wr_program {
    void (*run)(void);      /* initialises the globals, runs main, releases the globals */
    void (*uncaught)(void); /* reports the error in wr_err and ends the program */
    const char *const *files;
    wr_str *const *class_names; /* by class number */
    const wrk_fn *fns;
    int64_t fn_count;
} wr_program;

/* -------------------------------------------------------------------- lists */

/* 32 bytes; the same layout as WR_LIST_STRUCT */
typedef struct wrk_list { uint32_t rc; wr_len len; wr_len cap; char *data; } wrk_list;

enum {
    WRK_PLAIN, /* no references */
    WRK_REF,   /* pointer to a counted object, or NULL */
    WRK_FIXED, /* pointer to a counted object that may be immortal, or NULL */
    WRK_PARTS  /* several values, some of them references */
};

typedef struct wrk_elem {
    uint32_t size; /* bytes of one element */
    uint8_t kind;  /* WRK_* */
    uint8_t deep;  /* an element can contain lists of this type: WR_DROP_ENTER */
    /* WRK_PARTS: counts one more or one less for everything in the element at p.
     * WRK_REF and WRK_FIXED: `release` drops the object p, whose count has become 0; `retain` is NULL. */
    void (*retain)(void *p);
    void (*release)(void *p);
} wrk_elem;

static wrk_list *wrk_list_new(int64_t cap, uint32_t size);
static wrk_list *wrk_list_of(const void *data, int64_t n, const wrk_elem *e); /* copies and retains */
static void wrk_list_drop(wrk_list *l, const wrk_elem *e);                    /* its count has become 0 */
static void wrk_list_grow(wrk_list *l, uint32_t size);                        /* room for one more: cap < 4 ? 4 : cap * 2 */
static void wrk_list_reserve(wrk_list *l, int64_t n, uint32_t size);
/* Makes a gap for one element and returns it; the caller fills it. `len` already counts it. */
static void *wrk_list_insert(wrk_list *l, int64_t i, uint32_t size);
/* Closes the gap of element k, which is in range and whose value the caller has taken. */
static void wrk_list_cut(wrk_list *l, int64_t k, uint32_t size);
static void wrk_list_clear(wrk_list *l, const wrk_elem *e);
static wrk_list *wrk_list_slice(const wrk_list *l, int64_t lo, int64_t hi, const wrk_elem *e);
static wrk_list *wrk_list_copy(const wrk_list *l, const wrk_elem *e);
static wrk_list *wrk_list_concat(const wrk_list *a, const wrk_list *b, const wrk_elem *e);
static void wrk_list_extend(wrk_list *l, const wrk_list *o, const wrk_elem *e); /* o may be l */
static wrk_list *wrk_list_repeat(const wrk_list *l, int64_t n, const wrk_elem *e);
static void wrk_list_reverse(wrk_list *l, uint32_t size);
static void wrk_list_swap(wrk_list *l, int64_t i, int64_t j, uint32_t size);

/* list[str] and list[u8] */
static wrk_list *wrk_split(const wr_str *s, const wr_str *sep, wr_loc loc);
static wrk_list *wrk_split_ws(const wr_str *s);
static wr_str *wrk_join(const wr_str *sep, const wrk_list *l);
static wrk_list *wrk_list_dir(const wr_str *path); /* NULL on failure */
static wrk_list *wrk_args(void);
static wrk_list *wrk_read_bytes(const wr_str *path); /* NULL on failure */
static bool wrk_write_bytes(const wr_str *path, const wrk_list *l, int64_t how);

/* ----------------------------------------------------------- dicts and sets */

/* 64 bytes; the same layout as WR_TABLE_STRUCT */
typedef struct wrk_table {
    uint32_t rc; uint32_t shift;
    wr_len len, used, cap, last, head;
    char *ent;
    wr_slot *idx;
} wrk_table;

/* An entry: the hash (u32, 0 = removed) at offset 0, the key at offset 8, the value at offset `val`. Keys
 * of all integer kinds, `bool` and plain enums are an int64_t, float keys a double, text keys a pointer. Other keys
 * (tuples, structs, objects ...) lie there as they are and are passed by address. */
typedef struct wrk_entry {
    uint32_t size;      /* bytes of an entry, a multiple of 8 */
    uint32_t val;       /* offset of the value, `size` for sets */
    uint8_t deep;       /* an entry can contain tables of this type */
    uint8_t user;       /* hashing or comparing keys has effects: see USER in WR_TABLE_FNS */
    uint8_t missing;    /* how "key not found" shows the key: 0 not at all, 1 int, 2 u64, 3 float, 4 f32, 5 bool, 6 str */
    void (*retain)(void *entry);  /* everything in an entry; NULL: no references */
    void (*release)(void *entry);
    void (*retain_key)(void *key); /* keys passed by address only; NULL: no references */
    void (*release_key)(void *key);
    int64_t (*hash)(const void *key); /* keys passed by address only: the functions of Program::key_ops */
    bool (*eq)(const void *a, const void *b);
} wrk_entry;

static wrk_table *wrk_table_new(void);
static void wrk_table_drop(wrk_table *d, const wrk_entry *e); /* its count has become 0 */
static void wrk_table_resize(wrk_table *d, int64_t want, const wrk_entry *e);
static void wrk_table_clear(wrk_table *d, const wrk_entry *e);
static wrk_table *wrk_table_copy(wrk_table *d, const wrk_entry *e);
static int64_t wrk_table_next(const wrk_table *d, int64_t pos, const wrk_entry *e);
static void *wrk_table_at(const wrk_table *d, int64_t pos, const wrk_entry *e, wr_loc loc); /* D##_entry */

/* One set of functions per way to pass a key: i (int64_t), f (double), s (const wr_str *), u (const void *).
 *
 * get     address of the value (of the key for sets), NULL when the key is missing or an error was raised
 * at      the same, but panics with "key not found: ..." when it is missing. Not for keys that may raise.
 * put     address of the value to assign; a missing key gets an entry with a value of zero bytes first (the key is
 *         retained). NULL after an error. The caller releases the old value after it stored the new one.
 * add     puts a key into a set
 * remove  true if the key was there */
#define WRK_KEY_FNS(S, K) \
    static void *wrk_get_##S(wrk_table *d, K k, const wrk_entry *e); \
    static void *wrk_at_##S(wrk_table *d, K k, const wrk_entry *e, wr_loc loc); \
    static void *wrk_put_##S(wrk_table *d, K k, const wrk_entry *e); \
    static void wrk_add_##S(wrk_table *d, K k, const wrk_entry *e); \
    static bool wrk_remove_##S(wrk_table *d, K k, const wrk_entry *e);
WRK_KEY_FNS(i, int64_t)
WRK_KEY_FNS(f, double)
WRK_KEY_FNS(s, const wr_str *)
WRK_KEY_FNS(u, const void *)

/* ---------------------------------------------------------- function values */

static bool wrk_fn_same(const wr_closure *a, const wr_closure *b);
static int64_t wrk_fn_hash(const wr_closure *a);
static wr_str *wrk_fn_name(const wr_closure *c); /* borrowed; "<function>" when unknown */
static bool wrk_fn_is_class(const wr_closure *c);
static int64_t wrk_fn_id(const wr_closure *c);
static wr_closure *wrk_fn_of(int64_t id); /* panics with "no such function" */

/* --------------------------------------------------------------- checked run */

/* In the variant for tests (WRK_CHECKED, together with WR_DEBUG) generated code counts through these. They end
 * the process with exit code 99 and a message when an object is used after its end or freed twice, and every
 * freed block is filled and never handed out again soon. */
static void *wrk_checked_alloc(size_t size);
static void wrk_checked_free(void *p, size_t size);
static void wrk_checked_retain(void *p);
static bool wrk_checked_release(void *p); /* true when the count has become 0 */

#endif /* WEAR_KILAT_H */
