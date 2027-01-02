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
  need no C compiler and build a changed program [6 to 21 times as fast as Go](#compile-time).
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

| program | WeaR `--release` | WeaR | C++ `-O2` | Rust `-O3` | WeaR wasm | WeaR JS | JavaScript | Python |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| nbody (gravity, floats) | 0.258 | 0.284 | 0.270 | 0.225 | 0.374 | 0.470 | 0.415 | 17.432 |
| spectral (nested loops, floats) | 0.202 | 0.205 | 0.204 | 0.201 | 0.301 | 0.455 | 0.296 | 20.617 |
| sieve (a large list of bools) | 0.588 | 0.648 | 0.592 | 0.580 | 0.802 | 0.824 | 0.799 | 12.240 |
| matmul (lists of lists of floats) | 0.774 | 0.729 | 0.685 | 0.684 | 0.963 | 1.148 | 1.190 | 45.923 |
| trees (many small objects) | 0.350 | 0.387 | 0.897 | 0.730 | 0.509 | 0.774 | 0.730 | 12.430 |
| dict (dict with int and str keys) | 0.613 | 0.656 | 0.609 | 0.552 | 1.179 | 1.748 | 1.626 | 2.467 |
| strings (text, character by character) | 0.054 | 0.065 | 0.044 | 0.036 | 0.176 | 1.284 | 1.508 | 2.088 |
| particles (list of structs) | 0.195 | 0.275 | 0.201 | 0.177 | 0.318 | 0.625 | 0.584 | 17.201 |

Compared with the faster of C++ and Rust, WeaR with `--release` takes about half the time where many small objects are made, up to 15 % more in six of the others, and
50 % more where text is built one character at a time. Programs of `wear build` without `--release` are made in milliseconds and take up to 20 % longer than those with it, `particles` 41 %.
Small programs like these say little about large ones; `python3 bench/run.py` measures them on your machine. The sources in all
languages are in [`bench/`](bench), written the same way without tricks for one compiler.
<!-- bench:end -->

## Compile time

<!-- compile:begin -->
Milliseconds for the whole command on the same machine, median of 9 runs, next to Go 1.27. The programs are the same in both languages, statement by statement, and each is one file:
20, 200 or 1,000 times a struct with a method and four functions with loops, lists, dicts and text.

| program | lines | | `build` after a change | `run` after a change | `run` again | size of the result |
|---|---:|---|---:|---:|---:|---:|
| hello world | 1 | WeaR | **8** | **8** | **4** | 103 kB |
| | 7 | Go | 170 | 135 | 51 | 2,346 kB |
| 20 times | 943 | WeaR | **16** | **16** | **4** | 128 kB |
| | 1,212 | Go | 216 | 178 | 49 | 2,423 kB |
| 200 times | 9,403 | WeaR | **68** | **69** | **4** | 336 kB |
| | 12,012 | Go | 741 | 643 | 47 | 2,845 kB |
| 1,000 times | 47,003 | WeaR | **436** | **398** | **7** | 1,260 kB |
| | 60,012 | Go | 2,616 | 2,330 | 55 | 4,881 kB |

Go has its library compiled already in these numbers; the first build on a machine takes it 4 to 6 seconds, and WeaR no longer than any other. Go compiles only the packages that
have changed, which helps in projects with many of them, while WeaR goes through the whole program each time. `python3 bench/compile.py` measures this on your machine.
<!-- compile:end -->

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

### Kecepatan kompilasi

Milidetik untuk seluruh perintah di satu komputer Linux (x86-64, 4 inti), median dari 9 kali, dibandingkan dengan Go 1.27. Programnya sama di kedua bahasa, pernyataan demi pernyataan.

| program | baris WeaR | `wear build` setelah diubah | `go build` setelah diubah | `wear run` tanpa perubahan | `go run` tanpa perubahan |
|---|---:|---:|---:|---:|---:|
| hello world | 1 | **8** | 170 | **4** | 51 |
| kecil | 943 | **16** | 216 | **4** | 49 |
| sedang | 9.403 | **68** | 741 | **4** | 47 |
| besar | 47.003 | **436** | 2.616 | **7** | 55 |

Pada angka ini pustaka Go sudah dikompilasi sebelumnya; build pertama Go di sebuah komputer memerlukan 4 sampai 6 detik, sedangkan WeaR tetap sama cepat.
Go hanya mengompilasi ulang paket yang berubah, jadi ia diuntungkan pada proyek dengan banyak paket. Ukur sendiri dengan `python3 bench/compile.py`.
Program hasil `wear build` berjalan paling banyak 20 % lebih lambat daripada hasil `wear build --release` pada tujuh dari delapan [program uji](#performance), dan 41 % pada satu program.

### Belajar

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
