# Contract between the generated wasm module and the JavaScript loader

`wear-backend-c` produces, for `CTarget::Wasm`, a C file (compiled to `.wasm` by clang) and `COutput::js_glue`, the source text
of one JavaScript object literal. `runtime/js/wasm_loader.js` receives both. `js_glue` is `None` when the program has neither `extern js`
functions nor exports; the loader then uses `{ imports: () => ({}), exports: {} }`.

## Shape of the glue

```js
{
  imports: (rt) => ({
    // key = name of the wasm import in module "env"
    wr_js_alert:  { call: (a0) => globalThis.alert(a0), params: ["str"], ret: "void" },
    wr_js_every:  { call: (a0, a1) => (/* user expression, evaluated once */)(a0, a1),
                    params: [{ fn: ["i64"], ret: "bool", call: "wr_call_closure_i64_bool" }, "f64"],
                    ret: "jsval" },
  }),
  exports: {
    // key = name of the wasm export
    add:   { params: ["i64", "i64"], ret: "i64" },
    greet: { params: ["str"], ret: "str" },
  },
}
```

`imports(rt)` is called once, before instantiation. `rt` is whatever object the loader wants user expressions to see; the generated code never
uses it. For every entry the loader installs `env[key] = (...raw) => toWasm(ret, entry.call(...raw.map(fromWasm)))`. `call` takes and returns
ordinary JavaScript values.

## Kinds

| kind | wasm type | JavaScript value | wasm to JS | JS to wasm |
|---|---|---|---|---|
| `"void"` | none | `undefined` | | |
| `"i64"` | i64 | Number | `Number(x)` | Number: `BigInt(Math.trunc(x))`, NaN and infinities give `0n`; BigInt: as is; bool: 0 or 1 |
| `"u64"` | i64 | Number | `Number(BigInt.asUintN(64, x))` | same as i64 |
| `"i8"` `"i16"` `"i32"` | i32 | Number | as is | as is (wasm applies ToInt32; the C side narrows) |
| `"u8"` `"u16"` `"u32"` | i32 | Number | `x >>> 0` | as is |
| `"f64"` `"f32"` | f64, f32 | Number | as is | `Number(x)` |
| `"bool"` | i32 | boolean | `x !== 0` | `x ? 1 : 0` |
| `"str"` | i32, address of a `wr_str` | string | decode, see below | `makeStr(String(x))` |
| `"jsval"` | i32, a handle | any value | `handles.get(h)` | a **new** handle |
| `{ fn, ret, call }` | i32, address of a closure | function | see below | not possible |

## Ownership

* **`str` from wasm** (import parameter, result of a closure trampoline or of an export). Import parameters are borrowed: read them, do not
  release them. Results are owned by JavaScript: decode, then call `wr_str_drop(ptr)`.
* **`str` to wasm** (import result, argument of a trampoline or of an export). `makeStr(s)`: encode to UTF-8, `p = wr_buf_alloc(n)`, copy the
  bytes to `p` (take a fresh view of `memory.buffer` after the allocation, memory may have grown), `str = wr_str_make(p, n)`. `wr_str_make` frees the
  buffer. As an import result the string now belongs to wasm. As an **argument**, it stays the caller's: call `wr_str_drop(str)` after the call returned
  (or threw).
* **`jsval`**. The loader keeps a table from handle (positive int32) to value. A handle that goes from JS to wasm is always a new entry and
  belongs to wasm, which calls the import `env.wr_js_drop(h)` exactly once when the last reference disappears. A handle that goes from wasm
  to JS is borrowed: look the value up, do not drop it. The one exception: the **result** of an export or a trampoline of kind `jsval` is owned by JS:
  look up, then remove the entry. Handle 0 is never used.
* **Functions** `{ fn: [parameter kinds], ret: kind, call: "export name" }`. The parameter is the address `p` of a closure, already retained for JavaScript.
  The loader turns it into a function that calls `exports[call](p, ...args)` with converted arguments and converts the result. `p` must be released
  with `wr_closure_drop(p)` once the JS function is unreachable (`FinalizationRegistry`). To give the same closure the same JS identity (needed for
  `removeEventListener`), keep a `Map` from `p` to a `WeakRef` of the function; on a hit, call `wr_closure_drop(p)` at once, since the first
  wrapper already holds a reference.

## Exports of every generated module

| export | signature | |
|---|---|---|
| `memory` | | the linear memory |
| `wr_main` | `()` | initialises the runtime and runs the program (libraries: the top-level code). Call exactly once, before anything else |
| `wr_buf_alloc` | `(n: i32) -> i32` | raw buffer |
| `wr_buf_free` | `(p: i32, n: i32)` | only for buffers not given to `wr_str_make` |
| `wr_str_make` | `(p: i32, n: i32) -> i32` | string from UTF-8 bytes, takes the buffer, result owned by the caller |
| `wr_str_drop` | `(s: i32)` | releases one reference |
| `wr_closure_drop` | `(c: i32)` | releases one reference |
| `wr_call_closure_*` | `(c: i32, ...) -> ...` | one per function type that reaches JavaScript |
| user exports | as described by `exports` | |

These helpers are defined in `runtime/c/wear_obj.h` and the generated code. A `wr_str` in wasm32 memory is `{ u32 rc; u32 hash; i32 len; i32 cps; i32 cap; u8 data[len]; }`, so the
bytes start at `s + 20` and their number is the i32 at `s + 8`.

## Imports the loader must provide in `env`

* one function per key of `imports(rt)`,
* `wr_js_drop(h: i32)` as described above,
* whatever `wear_rt.c` itself imports (output, clock, math; defined by the runtime).

Errors that a trampoline or an export raises are reported like an uncaught error (`error: Class: message` on stderr, then the exit
function of the runtime with status 1). `wr_main` returns normally for exit status 0.

## The loader and the runtime

`runtime/js/wasm_loader.js` is an ES module without dependencies for Node, Deno, Bun, browsers and workers. Its last line exports
`instantiate(source, options)`; a tool that embeds the text in another module drops that line and calls `wear_instantiate`. The options are
listed at the top of the file. The result is `{ run(), exports, memory }`: `run()` calls `wr_main` once and returns the exit status, `exports`
holds the converted functions and may be used after `run()`.

Link flags, besides `--target=wasm32 -DWR_WASM -nostdlib -ffreestanding -mbulk-memory -Wl,--no-entry`:

| flag | why |
|---|---|
| `-Wl,--export-memory` | the default of `wasm-ld`; the memory must not be imported |
| `-Wl,--stack-first` | an overflow of the C stack traps instead of overwriting global data |
| `-Wl,-z,stack-size=N` | the default of 64 KB is too small for recursion |
| `-Wl,--export=__stack_pointer` | lets the loader report such a trap as a stack overflow, and restore the pointer after an exception of JavaScript code passed through wasm |

Functions of `wear_rt.c` in `env`, all provided by the loader:

* `wr_host_write(fd, p, n)`, `wr_host_is_terminal(fd)`, `wr_host_exit(code)`, `wr_host_time_now()`, `wr_host_time_mono()` (seconds),
  `wr_host_sleep(seconds)`, `wr_host_entropy()`, and the mathematical functions `wr_host_sin` ... `wr_host_pow`.
* `wr_host_read_line(keep)` (`keep`: with the line break), `wr_host_read_file(p, n)`, `wr_host_list_dir(p, n)` (names separated by NUL), `wr_host_arg(i)` and `wr_host_env(p, n)` return the length of a
  text in bytes, or -1 when there is none. The loader keeps the bytes until `wr_host_take(dst)` copies them to a buffer of that size.
* `wr_host_arg_count()`; `wr_host_write_file(p, n, text, len, how)` (`how`: 0 new contents, 1 append, 2 the file must be new), `wr_host_file_exists`, `wr_host_remove_file` and `wr_host_make_dir` (each `(p, n)`) return 0 or 1. After
  one of these or `wr_host_read_file` or `wr_host_list_dir` failed, `wr_host_file_error()` is the error number (of Linux). In browsers there are no files: these fail with 95 ("not supported").

The runtime exports `wr_rt_flush()`. Standard output is buffered in wasm, so the loader calls it before every `extern js` function and after every call
from JavaScript. Output goes to `options.write`, else to `globalThis.__wear_write(fd, text)`, else to the process or the browser console.
A page with its own `__wear_write` should define `globalThis.__wear_read()` as well (a line for `input()`, or `null`): without it the loader calls
`prompt` with the last line only.

Life after `run()`: event handlers and timers may call closures as long as the page or process lives, therefore generated code must not release
global variables at the end of `wr_main`. After a panic, a trap or `exit()` the program is dead and later calls fail with the same error.

| event | result |
|---|---|
| panic | its text on stderr, status 101 |
| exception of an `extern js` function that nobody in JavaScript catches | `panic: JavaScript error: ...`, status 101 |
| recursion without end (engine stack or C stack) | `panic: stack overflow (infinite recursion?)`, status 101 |
| any other trap | `panic: WebAssembly trap: ...`, status 101 |
| any of these with `library: true` | the process goes on: `run()` or the export throws `WearPanic` with `message` and `code`. Only a panic of the program itself is also written to stderr |
