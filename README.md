# WeaR Lang

A statically typed programming language that is as easy to write as Python, compiles to native programs like C++, manages
memory without a garbage collector, and runs in the browser. Keywords can be English, Indonesian, or a mix of both.

[Bahasa Indonesia](#bahasa-indonesia) · [Tutorial](docs/TUTORIAL.md) · [Belajar WeaR](docs/BELAJAR.md) · [Library](docs/LIBRARY.md) · [Language specification](docs/spec/LANGUAGE.md)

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

## What it gives you

- **Easy syntax.** Indentation or braces, inferred types, f-strings, comprehensions, `match`, operator overloading,
  generators, decorators, `async`/`await`. Many everyday Python programs run unchanged.
- **Native programs.** WeaR compiles through C with your system's `clang` or `gcc`. The result is one executable without a runtime to install.
- **Memory without a collector.** The compiler inserts the releases. Structs are stored inline, unshared values are updated in place,
  and there are no pauses. Reference cycles need one `weak` link; `wear run --debug` reports leaks.
- **Errors before running.** Every value has a type, found by the compiler if you do not write it. What Python would only notice while running, such as a value that
  may be missing or a list that mixes types, gives a warning and is tested by the running program; `--strict` makes most of it errors.
- **Everywhere.** Native for Linux, macOS and Windows; JavaScript modules for Node, Deno, Bun and browsers; WebAssembly; single-file web pages.
- **Several things at once.** `asyncio` with tasks, queues and timeouts, and `multiprocessing` and `concurrent.futures` with real processes on Linux and macOS.
- **Batteries.** Over 70 [library modules](docs/LIBRARY.md): the everyday ones of Python (`math json csv re datetime random itertools functools
  collections pathlib argparse logging unittest` ...), `http` (web server), `game` (2D games on the desktop and in the browser) and `web` (DOM).
- **Tools.** [Packages](docs/PACKAGES.md) from git repositories or folders, formatter, REPL, watch mode, development server, language server and a [VS Code extension](editors/vscode).

## Get started

You need [Rust](https://rustup.rs) to build the compiler, and `clang` or `gcc` for native programs. JavaScript output needs neither.

```sh
cargo build --release -p wear-cli      # the compiler is target/release/wear
./target/release/wear run examples/v2/hello.wr
```

| Command | Result |
|---|---|
| `wear run app.wr` | compile and run |
| `wear run --target js app.wr` | run it with Node; options go before the file, what follows it is for the program |
| `wear build app.wr` | native executable |
| `wear build app.wr --target windows` | native executable for another system |
| `wear build app.wr --target web` | one HTML file |
| `wear build app.wr --target js` | JavaScript module with TypeScript declarations |
| `wear build app.wr --target wasm` | WebAssembly |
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
Seconds, fastest of 7 runs with the start of the process, on one Linux machine (x86-64, 4 cores, clang 18, rustc 1.100, Node 22, Python 3.13):

| program | WeaR | C++ `-O2` | Rust `-O3` | WeaR wasm | WeaR JS | JavaScript | Python |
|---|---:|---:|---:|---:|---:|---:|---:|
| nbody (gravity, floats) | 0.201 | 0.242 | 0.213 | 0.331 | 0.412 | 0.413 | 24.057 |
| spectral (nested loops, floats) | 0.162 | 0.202 | 0.205 | 0.288 | 0.455 | 0.296 | 20.512 |
| sieve (a large list of bools) | 0.626 | 0.561 | 0.559 | 0.791 | 0.797 | 0.737 | 11.332 |
| matmul (lists of lists of floats) | 0.714 | 0.663 | 0.587 | 0.944 | 1.087 | 1.061 | 47.545 |
| trees (many small objects) | 0.342 | 0.868 | 0.726 | 0.418 | 0.645 | 0.627 | 13.008 |
| dict (dict with int and str keys) | 0.586 | 0.602 | 0.589 | 1.017 | 1.723 | 1.472 | 2.403 |
| strings (text, character by character) | 0.069 | 0.045 | 0.036 | 0.233 | 1.099 | 1.279 | 2.016 |
| particles (list of structs) | 0.187 | 0.200 | 0.176 | 0.283 | 0.592 | 0.570 | 14.988 |

Compared with the faster of C++ and Rust, native WeaR takes between 20 % less and 22 % more time in six of these programs, about half the time where many
small objects are made, and almost twice the time where text is built one character at a time. Small programs like these say little about large ones; `python3 bench/run.py` measures them on your machine. The sources in all
languages are in [`bench/`](bench), written the same way without tricks for one compiler.
<!-- bench:end -->

## How it works

```
*.wr ─ lexer, parser ─ types, monomorphization ─ typed IR ─┬─ C ─ clang/gcc ─ native, wasm
      (keywords are data)                                  └─ JavaScript
```

The compiler is a Rust workspace without external dependencies, and the standard library is written in WeaR. See
[ARCHITECTURE.md](docs/spec/ARCHITECTURE.md).

```sh
cargo test --workspace                 # unit tests
./target/release/wear selftest tests   # every language test on native, debug, JavaScript and WebAssembly
python3 tools/test_docs.py             # every example of the tutorials
python3 tools/fuzz.py --count 200      # random programs compared with Python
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

```sh
cargo build --release -p wear-cli
./target/release/wear run examples/v2/halo.wr
```

Mulai dari [Belajar WeaR](docs/BELAJAR.md). Pesan kesalahan juga tersedia dalam bahasa Indonesia: atur `WEAR_LANG=id` atau pakai `--msg id`.

## WeaR 1

The original self-hosted compiler ([`compiler.wr`](compiler.wr), [`compiler.c`](compiler.c)) is still in this repository. WeaR 2 accepts WeaR 1 programs.

```sh
wear.exe input.wr            # writes output.c
gcc output.c -o program.exe
```

`build_v1.bat` rebuilds it from source.

## License

See [LICENSE](LICENSE).
