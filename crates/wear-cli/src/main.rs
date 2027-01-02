//! The `wear` command.

mod again;
mod args;
mod build;
mod builtins;
mod cache;
mod clock;
mod commands;
mod doc;
mod front;
#[cfg(any(target_os = "linux", windows))]
mod heap;
mod json;
mod kilat;
mod lsp;
mod members;
mod names;
mod packages;
mod proc;
mod project;
mod repl;
mod run;
mod selftest;
mod serve;
mod support;
mod symbols;
mod tester;
mod toolchain;
mod ui;
mod wasm;
mod web;

use args::{parse, Opts, Shape};
use front::{EXIT_INTERNAL, EXIT_USAGE};
use ui::tr;
use wear_syntax::diag::Lang;

#[cfg(any(target_os = "linux", windows))]
#[global_allocator]
static PIECES: heap::Pieces = heap::Pieces;

/// The parser and the later passes recurse over the program, so the compiler runs on a thread with a
/// large stack. Only touched pages cost memory.
pub const STACK: usize = if cfg!(target_pointer_width = "64") { 512 << 20 } else { 64 << 20 };

struct Command {
    name: &'static str,
    /// Options besides the global ones.
    options: &'static [&'static str],
    shape: Shape,
    run: fn(&Opts) -> Result<i32, i32>,
}

const RUN_OPTIONS: &[&str] = &[
    "--target", "--release", "--debug", "--cc", "--cflags", "--link", "--native-cpu", "--no-run",
];

const COMMANDS: &[Command] = &[
    Command { name: "run", options: RUN_OPTIONS, shape: Shape::Program, run: run::run },
    Command {
        name: "build",
        options: &[
            "--target", "--release", "--debug", "--out", "--lib", "--cc", "--cflags", "--link", "--native-cpu",
            "--minimal", "--wasm",
        ],
        shape: Shape::Files,
        run: commands::build,
    },
    Command {
        name: "test",
        options: &["--target", "--release", "--debug", "--cc", "--cflags", "--link", "--timeout"],
        shape: Shape::Files,
        run: tester::test,
    },
    Command { name: "check", options: &["--target", "--json"], shape: Shape::Files, run: commands::check },
    Command { name: "fmt", options: &["--check"], shape: Shape::Files, run: commands::fmt },
    Command { name: "translate", options: &["--to", "--out"], shape: Shape::Files, run: commands::translate },
    Command { name: "doc", options: &[], shape: Shape::Files, run: doc::doc },
    Command { name: "new", options: &[], shape: Shape::Files, run: project::new },
    Command { name: "add", options: &[], shape: Shape::Files, run: packages::add },
    Command { name: "remove", options: &[], shape: Shape::Files, run: packages::remove },
    Command { name: "install", options: &[], shape: Shape::Files, run: packages::install },
    Command { name: "update", options: &[], shape: Shape::Files, run: packages::update },
    Command { name: "list", options: &[], shape: Shape::Files, run: packages::list },
    Command { name: "repl", options: &["--target", "--release", "--debug", "--cc"], shape: Shape::Files, run: repl::repl },
    Command { name: "watch", options: RUN_OPTIONS, shape: Shape::Program, run: run::watch },
    Command {
        name: "serve",
        options: &["--port", "--wasm", "--release", "--debug", "--cflags"],
        shape: Shape::Files,
        run: serve::serve,
    },
    Command {
        name: "bench",
        options: &["--target", "--release", "--debug", "--cc", "--cflags", "--link", "--native-cpu", "--count"],
        shape: Shape::Measured,
        run: run::bench,
    },
    Command {
        name: "emit",
        options: &["--hir", "--ast", "--c", "--js", "--mir", "--mir-c", "--target", "--release", "--debug", "--lib"],
        shape: Shape::Files,
        run: commands::emit,
    },
    Command { name: "lsp", options: &["--stdio"], shape: Shape::Files, run: lsp::lsp },
    Command { name: "selftest", options: &["--target", "--timeout", "--shard"], shape: Shape::Files, run: selftest::selftest },
    Command { name: "targets", options: &["--cc"], shape: Shape::Files, run: project::targets },
    Command { name: "version", options: &[], shape: Shape::Files, run: |_| { ui::outln(&version()); Ok(0) } },
    Command { name: "help", options: &[], shape: Shape::Files, run: |_| { ui::out(&help()); Ok(0) } },
];

fn version() -> String {
    format!("wear {} ({}-{})", env!("CARGO_PKG_VERSION"), std::env::consts::ARCH, std::env::consts::OS)
}

fn main() {
    let begin = std::time::Instant::now();
    ui::init_from_env();
    let words: Vec<String> = std::env::args_os().skip(1).map(|a| a.to_string_lossy().into_owned()).collect();
    install_panic_message();
    // Systems with little memory may refuse the large stack.
    let start = |size: usize| {
        let words = words.clone();
        std::thread::Builder::new().stack_size(size).spawn(move || dispatch(&words, begin))
    };
    let worker = start(STACK).or_else(|_| start(STACK / 8));
    let code = match worker.map(|w| w.join()) {
        Ok(Ok(Ok(code) | Err(code))) => code,
        // The panic hook has already explained what happened.
        Ok(Err(_)) => EXIT_INTERNAL,
        Err(e) => {
            ui::error(&e.to_string());
            EXIT_INTERNAL
        }
    };
    std::process::exit(code);
}

/// A panic is a bug in the compiler; say so instead of showing Rust's message alone.
fn install_panic_message() {
    std::panic::set_hook(Box::new(|info| {
        let place = info.location().map(|l| format!("{}:{}", l.file(), l.line())).unwrap_or_default();
        let payload = info.payload();
        let text = payload
            .downcast_ref::<String>()
            .map(String::as_str)
            .or_else(|| payload.downcast_ref::<&str>().copied())
            .unwrap_or("panic");
        ui::error(&tr!("internal compiler error: {text} ({place})", "galat internal kompiler: {text} ({place})"));
        ui::help(&tr!(
            "this is a bug in WeaR, please report it with your program",
            "ini kesalahan di WeaR, mohon laporkan beserta program Anda"
        ));
    }));
}

fn dispatch(words: &[String], begin: std::time::Instant) -> Result<i32, i32> {
    // `wear --msg id help`: global options may also come before the command.
    let mut words = words.to_vec();
    let mut leading = vec![];
    while words.first().is_some_and(|w| w == "--msg" || w == "--lang") && words.len() >= 2 {
        leading.extend(words.drain(..2));
    }
    while words.first().is_some_and(|w| w.starts_with("--msg=") || w.starts_with("--lang=")) {
        leading.push(words.remove(0));
    }
    let Some(first) = words.first().cloned() else {
        // Validates and applies `--msg`.
        parse(&leading, &[], Shape::Files).map_err(usage_error)?;
        ui::out(&help());
        return Ok(0);
    };
    let name = match first.as_str() {
        "-h" | "--help" | "bantuan" => "help",
        "-V" | "--version" => "version",
        other => other,
    };
    let command = COMMANDS.iter().find(|c| c.name == name);
    let (command, rest) = match command {
        Some(command) => (command, &words[1..]),
        // `wear file.wr` and `wear --release file.wr` run the file.
        None if first.starts_with('-') || first.ends_with(".wr") || std::path::Path::new(&first).is_file() => {
            (&COMMANDS[0], &words[..])
        }
        None => {
            parse(&leading, &[], Shape::Files).map_err(usage_error)?;
            let mut text = tr!("unknown command '{first}'", "perintah '{first}' tidak dikenal");
            if let Some(near) = args::nearest(&first, COMMANDS.iter().map(|c| c.name)) {
                text += &tr!(" (did you mean '{near}'?)", " (maksudnya '{near}'?)");
            }
            return Err(usage_error(text));
        }
    };
    leading.extend_from_slice(rest);
    let opts = parse(&leading, command.options, command.shape).map_err(usage_error)?;
    if opts.help {
        ui::out(&help());
        return Ok(0);
    }
    if opts.time {
        clock::start(begin);
    }
    if let Some(name) = opts.files.first().filter(|f| first.starts_with('-') && COMMANDS.iter().any(|c| c.name == *f)) {
        return Err(usage_error(tr!(
            "options go after the command: wear {name} {first} ...",
            "opsi ditulis setelah perintah: wear {name} {first} ..."
        )));
    }
    if let Some(name) = opts.dialect.as_deref().filter(|name| wear_syntax::dialect::find(name).is_none()) {
        let known = wear_syntax::dialect::codes();
        return Err(usage_error(tr!("unknown dialect '{name}'; known: {known}", "dialek '{name}' tidak dikenal; yang ada: {known}")));
    }
    let code = (command.run)(&opts);
    clock::show();
    code
}

fn usage_error(text: String) -> i32 {
    ui::error(&text);
    ui::help(&tr!("`wear help` lists all commands", "`wear help` menampilkan semua perintah"));
    EXIT_USAGE
}

fn help() -> String {
    let version = version();
    match ui::lang() {
        Lang::En => format!("{version}\n{HELP_EN}"),
        Lang::Id => format!("{version}\n{HELP_ID}"),
    }
}

const HELP_EN: &str = r#"
usage: wear <command> [options]        wear [options] file.wr [args...]

run, build, check, watch, serve and bench use main.wr in the current directory
when you omit the file. Pass a directory to use its main.wr instead.

commands
  run [file] [args...]     compile and run
      --target native|js|wasm   --release   --debug   --no-run
                           before the file: everything after it belongs to the program
  build [file]             make a program or library
      -o <path>            output path
      --target native      native program for this machine (default); needs no C compiler
      --target js          ES module for Node, Deno, Bun and browsers
      --target wasm        .wasm and an .mjs loader
      --target web         one self-contained .html page (--wasm: with wasm inside)
      --target c           C source
      --target windows|linux|linux-arm64|macos|macos-x64
                           native program for another system; windows needs no C compiler either
      --lib                library: shared library + header, or .mjs + .d.ts
      --release            optimise: the fastest program, with a C compiler
      --debug              checks and debug info   --minimal     smallest size
      --native-cpu         use every feature of this CPU
      --cc <compiler>      --cflags "<flags>"      -l <library>
  test [files] [words]     run the tests of this folder: test "adds": assert add(1, 2) == 3
      --target native,js   --timeout <seconds>   -v  (show every test)
  check [files...]         check without running (--json for editors, --target)
  fmt files...             format in place (--check: only report)
  translate file --to id   rewrite keywords in another language (-o <path>)
  doc [name]               the standard library: json, str, sorted, math.sqrt, str.split
  new name                 create a project
  add <what>[@version]     use a package: a git address, owner/repo on GitHub, or a folder
  remove <name>            stop using a package
  install                  get exactly the packages that wear.lock describes
  update [name]            newest compatible versions
  list                     the packages of this project
  repl                     interactive session
  watch [file] [args...]   run again after every change
  serve [file]             web page with live reload (--port <n>, --wasm)
  bench [file]             measure run time (-n <runs>, -- <args of the program>)
  emit file                print --hir, --mir, --ast, --c or --js
  lsp                      language server for editors
  selftest [dir] [filter]  run the test suite (--target kilat,kilat-windows,native,native-debug,js,wasm)
      --shard K/N          run part K of N, starting at 1
  targets                  what works on this machine
  version, help

everywhere
  --msg en|id              language of messages (also WEAR_LANG)
  --lang <code>            dialect of source files without a `#lang` line
  --strict                 a value that may be none must be tested before it is used (else a warning)
  --time                   show how long each step took

exit status: 0 success, 1 compile error, 2 wrong usage, 70 internal error; `run` returns the program's own status
"#;

const HELP_ID: &str = r#"
pemakaian: wear <perintah> [opsi]      wear [opsi] berkas.wr [argumen...]

Tanpa nama berkas, run, build, check, watch, serve, dan bench memakai main.wr
di direktori saat ini. Berikan nama direktori untuk memakai main.wr di dalamnya.

perintah
  run [berkas] [argumen...]  kompilasi dan jalankan
      --target native|js|wasm   --release   --debug   --no-run
                           sebelum berkas: semua yang ada setelahnya milik program
  build [berkas]           buat program atau pustaka
      -o <path>            letak hasil
      --target native      program native untuk mesin ini (bawaan); tanpa kompiler C
      --target js          modul ES untuk Node, Deno, Bun, dan peramban
      --target wasm        .wasm dan pemuat .mjs
      --target web         satu halaman .html mandiri (--wasm: dengan wasm di dalamnya)
      --target c           kode C
      --target windows|linux|linux-arm64|macos|macos-x64
                           program native untuk sistem lain; windows juga tanpa kompiler C
      --lib                pustaka: shared library + header, atau .mjs + .d.ts
      --release            optimalkan: program paling cepat, dengan kompiler C
      --debug              pemeriksaan dan info debug   --minimal  ukuran terkecil
      --native-cpu         pakai semua fitur CPU ini
      --cc <kompiler>      --cflags "<flag>"       -l <pustaka>
  test [berkas] [kata]     jalankan uji di folder ini: uji "menjumlah": pastikan tambah(1, 2) == 3
      --target native,js   --timeout <detik>   -v  (tampilkan setiap uji)
  check [berkas...]        periksa tanpa menjalankan (--json untuk editor, --target)
  fmt berkas...            rapikan di tempat (--check: hanya laporkan)
  translate berkas --to id ganti kata kunci ke bahasa lain (-o <path>)
  doc [nama]               pustaka standar: json, str, sorted, math.sqrt, str.split
  new nama                 buat proyek
  add <apa>[@versi]        pakai paket: alamat git, pemilik/repo di GitHub, atau folder
  remove <nama>            berhenti memakai paket
  install                  ambil persis paket yang dicatat di wear.lock
  update [nama]            versi terbaru yang masih cocok
  list                     paket proyek ini
  repl                     sesi interaktif
  watch [berkas] [argumen...]  jalankan lagi setiap ada perubahan
  serve [berkas]           halaman web yang memuat ulang sendiri (--port <n>, --wasm)
  bench [berkas]           ukur waktu jalan (-n <kali>, -- <argumen program>)
  emit berkas              cetak --hir, --mir, --ast, --c, atau --js
  lsp                      server bahasa untuk editor
  selftest [dir] [saring]  jalankan semua uji (--target kilat,kilat-windows,native,native-debug,js,wasm)
      --shard K/N          jalankan bagian ke-K dari N, mulai dari 1
  targets                  apa yang bisa dipakai di mesin ini
  version, help

di mana saja
  --msg en|id              bahasa pesan (juga WEAR_LANG)
  --lang <kode>            dialek berkas tanpa baris `#lang`
  --strict                 nilai yang mungkin kosong wajib diperiksa sebelum dipakai (tanpa ini: peringatan)
  --time                   tampilkan lama setiap langkah

status keluar: 0 berhasil, 1 galat kompilasi, 2 salah pakai, 70 galat internal; `run` memakai status program
"#;
