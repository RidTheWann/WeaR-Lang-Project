# WeaR 2 compiler architecture

```
 *.wr (any dialect) ─► wear-syntax ─► AST ─► wear-sema ─► typed IR ─┬► wear-backend-native ─► native program (x86-64 Linux, Windows)
   std/*.wr (embedded)   lexer, parser        inference,   wear-ir   ├► wear-backend-c  ─► C11 ─► cc    ─► native program, optimised
                         dialect tables       generics,              │                      └─► clang ─► .wasm + loader
                                              desugaring             └► wear-backend-js ─► ES module (Node, Deno, Bun, browsers)
```

| path | contents |
|---|---|
| `crates/wear-syntax` | source map, diagnostics (English + Indonesian), dialect tables, lexer, AST, parser, dialect translation |
| `crates/wear-ir` | types, typed IR (`hir.rs` documents all semantics backends rely on), dump, verifier |
| `crates/wear-sema` | modules, names, type inference, monomorphization, generators and coroutines (as state machines), desugaring to IR |
| `std/prelude.wr`, `std/*.wr` | library written in WeaR, embedded into the compiler |
| `crates/wear-backend-c` + `runtime/c` | C generator, reference counting, C runtime for native and wasm |
| `crates/wear-backend-native` + `runtime/c/kilat.c` | "Kilat": machine code, executables and a linker of its own, for `wear run` and `wear build` without `--release` |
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
4. **No dependencies.** The compiler uses only the Rust standard library; generated C needs only a C11 compiler, wasm needs clang, JS and Kilat need nothing.
   `crates/wear-cli/src/toolchain.rs` finds the compiler (clang, gcc or cc; gcc first on Windows) and `build.rs` chooses the options. gcc gets
   `-fno-ipa-bit-cp`, because gcc 15.2 compiles correct C wrongly without it (`tests/run/int_bits_across_calls.wr`).

## Kilat

`wear run` and `wear build` take milliseconds because no other program is involved: no C compiler, no assembler, no linker.

```
typed IR ─ lower ─► MIR ─ opt ─► MIR ─ ra, x64 ─► code of each function ─ stub ─► executable
```

* `lower.rs` decides where references are counted, with the analyses of `wear-backend-c`, and turns every function into MIR, code with virtual registers (`mir.rs`).
  `opt` makes it faster, `ra.rs` gives the virtual registers real ones, `x64` writes the instructions. The functions are spread over all processors.
* The runtime is the same C code as for the other backend (`runtime/c`). The build script compiles it into small executables that are complete but for the
  program, and the compiler contains them. Linking is appending the code and the data of the program and filling in the addresses (`stub.rs`).
* Each system has two of these executables. The small one is enough for most programs and has no library: on Linux it calls the system directly, on
  Windows only `kernel32.dll`. The other one has the functions of `math`, local time, `http` and `game`.
* On Windows, runtime and program use the calling convention of Linux inside, only the calls of the system differ. So both systems run the same machine
  code, and either one can build programs for the other.
* A program that did not change starts without the front end: the cache has a record of the files it was made from (`wear-cli/src/again.rs`).
