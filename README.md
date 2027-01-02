# WeaR Lang

A statically typed programming language that is as easy to write as Python, compiles to native programs like C++, manages
memory without a garbage collector, and runs in the browser. Keywords can be English, Indonesian, or a mix of both.

[Try WeaR online](https://ridthewann.github.io/WeaR-Lang-Project/playground/) · [Bahasa Indonesia](#bahasa-indonesia) · [Tutorial](docs/TUTORIAL.md) · [Belajar WeaR](docs/BELAJAR.md) · [Library](docs/LIBRARY.md) · [Language specification](docs/spec/LANGUAGE.md)

```wear
struct Item:
    name: str
    price: float
    qty: int = 1

def total(items: list[Item]) -> float:
    return sum([i.price * i.qty for i in items])

cart = [Item("Kopi", 12.5, 2), Item("Roti", 8)]
for i in cart:
    print(f"{i.name:<6}{i.price * i.qty:>8.2f}")
print("Total", total(cart))
```
```output
Kopi     25.00
Roti      8.00
Total 33.0
```

[Try in the playground](https://ridthewann.github.io/WeaR-Lang-Project/playground/?lesson=en-cart "Shopping cart")

The same language with Indonesian keywords:

```wear
fungsi sapa(nama: str, sopan: bool = salah) -> str:
    jika sopan:
        kembalikan "Selamat pagi, " + nama
    kembalikan "Hai " + nama

untuk nama dalam ["Budi", "Siti"]:
    cetak sapa(nama, sopan=nama == "Siti")
```
```output
Hai Budi
Selamat pagi, Siti
```

[Coba di playground](https://ridthewann.github.io/WeaR-Lang-Project/playground/?lesson=id-sapa "Menyapa pengguna")

## What it gives you

- **Easy syntax.** Indentation or braces, inferred types, f-strings, comprehensions, `match`, pipes (`words |> sorted |> print`), operator overloading,
  generators, decorators, `async`/`await`. Many everyday Python programs run unchanged.
- **Programs in milliseconds.** WeaR writes machine code itself on Linux and Windows (x86-64), with a code generator and a linker of its own. `wear run` and `wear build`
  need no C compiler and are [many times faster than Go](#compile-time).
- **Native programs.** The result is one executable without a runtime to install. `--release` goes through C and your system's `clang` or `gcc` for the fastest program.
- **Memory without a collector.** The compiler inserts the releases. Structs are stored inline, unshared values are updated in place,
  and there are no pauses. Reference cycles need one `weak` link; `wear run --debug` reports leaks.
- **Errors before running.** Every value has a type, found by the compiler if you do not write it. What Python would only notice while running, such as a value that
  may be missing or a list that mixes types, gives a warning and is tested by the running program; `--strict` makes most of it errors.
- **Everywhere.** Native for Linux, macOS and Windows; JavaScript modules for Node, Deno, Bun and browsers; WebAssembly; single-file web pages.
- **GPU graphics in the browser.** Write pixel and vertex shaders as WeaR functions. The [gpu module](docs/LIBRARY.md#gpu) uses
  WebGL 2 on JavaScript and WebAssembly pages. Try the [aurora example](examples/v2/web/aurora.wr) with the compiler built from source.
- **Several things at once.** `asyncio` with tasks, queues and timeouts, and `multiprocessing` and `concurrent.futures` with real processes on Linux and macOS.
- **Batteries.** Over 70 [library modules](docs/LIBRARY.md): the everyday ones of Python (`math json csv re datetime random itertools functools
  collections pathlib argparse logging unittest` ...), `http` (web server), `game` (2D games on the desktop and in the browser) and `web` (DOM).
- **Tools.** [Packages](docs/PACKAGES.md) from git repositories or folders, formatter, REPL, watch mode, development server, language server and a [VS Code extension](editors/vscode).

## Get started

[Try a lesson in your browser](https://ridthewann.github.io/WeaR-Lang-Project/playground/?lesson=en-hello) and press **Run**. Change `Ada` to your name and run it again.
The playground compiles your code on your device. **Save .wr** downloads the current program as `main.wr`.
You can also [download a released compiler](https://github.com/RidTheWann/WeaR-Lang-Project/releases) or build the latest version from source.

You need [Rust](https://rustup.rs) and `clang` or `gcc` to build the compiler (on Windows `clang`: `winget install LLVM.LLVM`). The finished compiler needs nothing else on
Linux and Windows with x86-64; `--release`, WebAssembly and native programs on other machines use `clang` or `gcc`.

```sh
cargo build --release -p wear-cli      # the compiler is target/release/wear
./target/release/wear run examples/v2/hello.wr
```

With the compiler on your `PATH`, start a project using the source build above.
`check`, `run` and `build` use `main.wr` when you omit the file or pass a folder.

```sh
wear new hello
cd hello
wear check
wear run
wear build --target web -o index.html
```

| Command | Result |
|---|---|
| `wear run app.wr` | compile and run |
| `wear run --target js app.wr` | run it with Node; options go before the file, what follows it is for the program |
| `wear build app.wr` | native executable, in milliseconds |
| `wear build app.wr --release` | optimised with `clang` or `gcc` |
| `wear build app.wr --target windows` | native executable for another system |
| `wear build app.wr --target web` | one HTML file |
| `wear build app.wr --target js` | JavaScript module with TypeScript declarations |
| `wear build app.wr --target wasm` | WebAssembly |
| `wear test` | run the tests of a project, `test "adds": assert add(1, 2) == 3`, on all cores |
| `wear add owner/repo` | use a package from GitHub, any git address or a folder |
| `wear check`, `fmt`, `doc`, `repl`, `watch`, `serve`, `lsp` | tools |
| `wear translate app.wr --to id` | the same program with Indonesian keywords |

## Examples

| | |
|---|---|
| [`games/ular.wr`](examples/v2/games/ular.wr), [`games/breakout.wr`](examples/v2/games/breakout.wr) | games for desktop and browser from one source |
| [`web/todo.wr`](examples/v2/web/todo.wr) | web page |
| [`server/catatan.wr`](examples/v2/server/catatan.wr) | web server with an API |
| [`calculator.wr`](examples/v2/calculator.wr), [`dijkstra.wr`](examples/v2/dijkstra.wr), [`bank.wr`](examples/v2/bank.wr), … | programs for the terminal |

## Performance

<!-- bench:begin -->
Seconds, fastest of 7 runs (Python: one run) with the start of the process, on one Linux machine (x86-64, 4 cores, clang 18, rustc 1.100, Node 22, Python 3.13). The same
program varies by up to 15 % between measurements there:

| program | WeaR | C++ `-O2` | Rust `-O3` | WeaR wasm | WeaR JS | JavaScript | Python |
|---|---:|---:|---:|---:|---:|---:|---:|
| nbody (gravity, floats) | 0.242 | 0.210 | 0.175 | 0.355 | 0.448 | 0.377 | 16.844 |
| spectral (nested loops, floats) | 0.193 | 0.191 | 0.193 | 0.279 | 0.443 | 0.240 | 19.369 |
| sieve (a large list of bools) | 0.558 | 0.588 | 0.540 | 0.699 | 0.773 | 0.770 | 10.896 |
| matmul (lists of lists of floats) | 0.651 | 0.649 | 0.566 | 0.932 | 1.043 | 1.073 | 42.295 |
| trees (many small objects) | 0.325 | 0.871 | 0.677 | 0.467 | 0.462 | 0.462 | 9.933 |
| dict (dict with int and str keys) | 0.524 | 0.586 | 0.518 | 0.988 | 1.608 | 1.439 | 2.528 |
| strings (text, character by character) | 0.053 | 0.044 | 0.035 | 0.168 | 0.990 | 1.088 | 1.867 |
| particles (list of structs) | 0.183 | 0.205 | 0.167 | 0.284 | 0.557 | 0.579 | 15.050 |

Compared with the faster of C++ and Rust, native WeaR takes about half the time where many small objects are made, up to 15 % more in five of the others, and
40 to 50 % more in `nbody` and where text is built one character at a time. Small programs like these say little about large ones; `python3 bench/run.py` measures them on your machine. The sources in all
languages are in [`bench/`](bench), written the same way without tricks for one compiler.
<!-- bench:end -->

## How it works

```
*.wr ─ lexer, parser ─ types, monomorphization ─ typed IR ─┬─ machine code ─ native (Linux and Windows, x86-64)
      (keywords are data)                                  ├─ C ─ clang/gcc ─ native (optimised, every system), wasm
                                                           └─ JavaScript
```

The compiler is a Rust workspace without external dependencies, and the standard library is written in WeaR. See
[ARCHITECTURE.md](docs/spec/ARCHITECTURE.md).

```sh
cargo test --workspace                 # unit tests
./target/release/wear selftest tests   # every language test on native, debug, JavaScript and WebAssembly
python3 tools/test_docs.py             # every example of the tutorials
python3 tools/fuzz.py --count 200      # random programs compared with Python
```

To take the playground and its lessons offline, build it with Rust and Python 3, then open
`target/WeaR-Playground.html` in a browser. This single file includes the compiler. The optional test uses Node.js.

```sh
rustup target add wasm32-unknown-unknown
sh tools/build_playground.sh
node tools/check_playground_examples.mjs
```

## Status

WeaR 2 is an alpha: the language can still change. Known limits:

- Integers have 64 bits, on JavaScript 53. There are no threads; on Windows, JavaScript and WebAssembly the tasks of `multiprocessing` run one after the other.
- Reference cycles without a `weak` link are not freed on native targets.
- Packages come from git repositories or folders, there is no central registry, and Python's packages cannot be used.
- `eval`, monkey patching and other things that need types at run time do not exist. [LANGUAGE.md](docs/spec/LANGUAGE.md) lists the differences.

<a id="bahasa-indonesia"></a>

## Bahasa Indonesia

WeaR adalah bahasa pemrograman bertipe statis yang ditulis semudah Python, dikompilasi menjadi program native seperti C++, mengelola memori
tanpa garbage collector, dan bisa berjalan di browser. Kata kunci boleh bahasa Indonesia, Inggris, atau campuran.

[Coba WeaR tanpa instalasi](https://ridthewann.github.io/WeaR-Lang-Project/playground/?lesson=id-halo). Tekan **Jalankan**, ganti `Budi` dengan namamu, lalu jalankan lagi.
Pilih **Unduh .wr** untuk menyimpan program sebagai `main.wr`.
Untuk memakai versi terbaru di komputer, buat kompiler dari kode sumber dengan Rust dan Clang atau GCC.

```sh
cargo build --release -p wear-cli
./target/release/wear run examples/v2/halo.wr
```

Setelah kompiler ini ada di `PATH`, buat proyek dengan `wear new --msg id halo`. Di dalam folder `halo`,
`wear check`, `wear run`, dan `wear build` otomatis memakai `main.wr`.

Mulai dari [Belajar WeaR](docs/BELAJAR.md). Pesan kesalahan juga tersedia dalam bahasa Indonesia: atur `WEAR_LANG=id` atau pakai `--msg id`.

Untuk menggambar di browser dengan WebGL 2, ikuti [panduan GPU](docs/BELAJAR.md#16-menggambar-dengan-gpu).
Modul ini memerlukan kompiler dari kode sumber terbaru dan belum tersedia di rilis 2.0.0.

## WeaR 1

The original self-hosted compiler ([`compiler.wr`](compiler.wr), [`compiler.c`](compiler.c)) is still in this repository. WeaR 2 accepts WeaR 1 programs.

```sh
wear.exe input.wr            # writes output.c
gcc output.c -o program.exe
```

`build_v1.bat` rebuilds it from source.

## License

See [LICENSE](LICENSE).
