# WeaR 2 compiler architecture

```
 *.wr (any dialect) ─► wear-syntax ─► AST ─► wear-sema ─► typed IR ─┬► wear-backend-c  ─► C11 ─► cc    ─► native program
   std/*.wr (embedded)   lexer, parser        inference,   wear-ir   │                      └─► clang ─► .wasm + loader
                         dialect tables       generics,              └► wear-backend-js ─► ES module (Node, Deno, Bun, browsers)
                                              desugaring
```

| path | contents |
|---|---|
| `crates/wear-syntax` | source map, diagnostics (English + Indonesian), dialect tables, lexer, AST, parser, dialect translation |
| `crates/wear-ir` | types, typed IR (`hir.rs` documents all semantics backends rely on), dump, verifier |
| `crates/wear-sema` | modules, names, type inference, monomorphization, generators and coroutines (as state machines), desugaring to IR |
| `std/prelude.wr`, `std/*.wr` | library written in WeaR, embedded into the compiler |
| `crates/wear-backend-c` + `runtime/c` | C generator, reference counting, C runtime for native and wasm |
| `crates/wear-backend-js` + `runtime/js` | JavaScript generator and runtime, wasm loader |
| `crates/wear-cli` | the `wear` command |
| `crates/wear-playground` | the front end + JS backend as WebAssembly for the web playground |
| `tests/run/*.wr` | programs with expected output `*.out` (and optional `*.in`, `*.code`), run on every target |
| `tests/fail/*.wr` | programs that must not compile; `# error: text` (`# warning: text`) comments mark the expected message on that line, `# strict` at the start asks for `--strict` |

Principles

1. **Backends stay small.** Everything that can be written in WeaR (`std/prelude.wr`) or desugared in sema is, so all targets
   behave the same by construction.
2. **Whole-program, monomorphic.** Only reachable code is compiled; generic code costs nothing at run time.
3. **Memory** is reference counting decided at compile time: parameters are borrowed, temporaries move, value types live inline. There is no
   collector and no pause. Cycles need `weak`; debug builds report leaks at exit.
4. **No dependencies.** The compiler uses only the Rust standard library; generated C needs only a C11 compiler, wasm needs clang, JS needs nothing.
   `crates/wear-cli/src/toolchain.rs` finds the compiler (clang, gcc or cc; gcc first on Windows) and `build.rs` chooses the options. gcc gets
   `-fno-ipa-bit-cp`, because gcc 15.2 compiles correct C wrongly without it (`tests/run/int_bits_across_calls.wr`).
