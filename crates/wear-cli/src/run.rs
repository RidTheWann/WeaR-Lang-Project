//! `wear run`, `wear watch` and `wear bench`.

use crate::args::{self, Mode, Opts};
use crate::build::{self, Kind};
use crate::front::{self, Unit, EXIT_COMPILE_ERROR, EXIT_USAGE};
use crate::toolchain::{self, JsEngine};
use crate::ui::{self, tr};
use crate::{again, cache, clock, kilat, proc, wasm};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant, SystemTime};
use wear_backend_c::CTarget;

/// A compiled program, ready to start.
pub struct Runnable {
    pub file: PathBuf,
    engine: Option<JsEngine>,
    /// Made by the built-in code generator, so it depends on nothing but the files of the program and the compiler.
    quick: bool,
}

impl Runnable {
    pub fn command(&self, args: &[String]) -> Command {
        let mut cmd = match &self.engine {
            Some(engine) => engine.command(&self.file),
            None => Command::new(&self.file),
        };
        cmd.args(args);
        cmd
    }
}

/// The main file: the argument, `main.wr` inside a directory argument, or `main.wr` right here.
pub fn main_file(opts: &Opts) -> Result<PathBuf, i32> {
    match opts.files.first() {
        Some(name) => {
            let path = PathBuf::from(name);
            let inner = path.join("main.wr");
            Ok(if path.is_dir() && inner.is_file() { inner } else { path })
        }
        None if Path::new("main.wr").is_file() => Ok(PathBuf::from("main.wr")),
        None => {
            ui::error(&tr!("which file? Example: wear run main.wr", "berkas yang mana? Contoh: wear run main.wr"));
            Err(EXIT_USAGE)
        }
    }
}

/// Decides between native code and a JavaScript engine.
pub fn run_kind(opts: &Opts) -> Result<Kind, i32> {
    let kind = Kind::parse(opts.target.as_deref()).map_err(|message| {
        ui::error(&message);
        EXIT_USAGE
    })?;
    match kind {
        Kind::Native if kilat::wanted(&kind, opts.mode.unwrap_or_default(), opts) => Ok(kind),
        Kind::Native if toolchain::native_cc(opts.cc.as_deref()).is_none() && opts.cc.is_none() => {
            if opts.target.is_none() && toolchain::js_engine().is_some() {
                ui::note(&tr!(
                    "no C compiler found, running with the js target (install clang or gcc for full speed)",
                    "kompiler C tidak ditemukan, dijalankan dengan target js (pasang clang atau gcc untuk kecepatan penuh)"
                ));
                return Ok(Kind::Js);
            }
            Ok(Kind::Native)
        }
        Kind::Native | Kind::Js | Kind::Wasm => Ok(kind),
        Kind::Web => {
            ui::error(&tr!("use `wear serve` to run a web page", "gunakan `wear serve` untuk menjalankan halaman web"));
            Err(EXIT_USAGE)
        }
        Kind::C | Kind::System(_) => {
            ui::error(&tr!(
                "this target can only be built, not run; use `wear build`",
                "target ini hanya bisa dibangun, tidak bisa dijalankan; gunakan `wear build`"
            ));
            Err(EXIT_USAGE)
        }
    }
}

fn need_engine() -> Result<JsEngine, i32> {
    toolchain::js_engine().ok_or_else(|| {
        ui::error(&tr!(
            "no JavaScript engine found; install Node.js, Bun or Deno",
            "mesin JavaScript tidak ditemukan; pasang Node.js, Bun atau Deno"
        ));
        EXIT_COMPILE_ERROR
    })
}

/// The cache, or a directory of this process when there is no cache.
fn output_dir() -> Result<PathBuf, i32> {
    if let Some(dir) = cache::dir() {
        return Ok(dir);
    }
    let dir = std::env::temp_dir().join(format!("wear-{}", std::process::id()));
    std::fs::create_dir_all(&dir).map_err(|e| {
        let dir = dir.display();
        ui::error(&tr!("cannot create {dir}: {e}", "tidak bisa membuat {dir}: {e}"));
        EXIT_COMPILE_ERROR
    })?;
    Ok(dir)
}

/// The file for the result of `parts`, which are everything that the result depends on.
fn entry(dir: &Path, parts: &[&str], ext: &str) -> PathBuf {
    let parts: Vec<&[u8]> = parts.iter().map(|p| p.as_bytes()).collect();
    dir.join(format!("{}{ext}", &cache::key(&parts)[..40]))
}

const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Compiles to wasm, reusing the cache. Gives the binary and the glue for the loader.
pub fn wasm_binary(unit: &Unit, mode: Mode, opts: &Opts) -> Result<(PathBuf, Option<String>), i32> {
    let dir = output_dir()?;
    let output = build::emit_c(unit.program()?, &unit.map, CTarget::Wasm, mode, false)?;
    let cc = build::need_cc(&Kind::Wasm, opts)?;
    let flags = build::wasm_flags(mode, opts);
    let foreign = build::foreign_inputs(&cc, &flags, opts);
    let binary = entry(&dir, &[&output.source, &flags.join("\0"), &cc.fingerprint(), &foreign, VERSION], ".wasm");
    if !cache::claim(&binary) {
        build::compile_c(&cc, &output.source, &flags, &[], &binary, opts)?;
        cache::trim(&dir);
    }
    Ok((binary, output.js_glue))
}

/// Translates a checked program for `kind`, reusing the cache.
pub fn prepare(unit: &Unit, kind: &Kind, mode: Mode, opts: &Opts) -> Result<Runnable, i32> {
    let program = unit.program()?;
    let dir = output_dir()?;
    match kind {
        Kind::Js => {
            let engine = need_engine()?;
            let output = build::emit_js(program, &unit.map, false);
            let file = entry(&dir, &["js", &output.code], ".mjs");
            if !cache::claim(&file) {
                write_new(&file, output.code.as_bytes())?;
                cache::trim(&dir);
            }
            Ok(Runnable { file, engine: Some(engine), quick: false })
        }
        Kind::Wasm => {
            let engine = need_engine()?.for_wasm();
            let (binary, glue) = wasm_binary(unit, mode, opts)?;
            let name = binary.file_name().unwrap_or_default().to_string_lossy().into_owned();
            let module = wasm::module(glue.as_deref(), &wasm::Source::Neighbour(name), program, false);
            let file = entry(&dir, &["wasm", &module], ".mjs");
            if !cache::claim(&file) {
                write_new(&file, module.as_bytes())?;
            }
            Ok(Runnable { file, engine: Some(engine), quick: false })
        }
        _ => {
            if let Some(code) = kilat::build(program, &unit.map, kind, mode, opts) {
                let file = dir.join(format!("{}{}", cache::quick_key(&[&code]), if cfg!(windows) { ".exe" } else { ".kilat" }));
                if !cache::claim(&file) {
                    build::write_program(&file, &code)?;
                    cache::trim(&dir);
                }
                return Ok(Runnable { file, engine: None, quick: true });
            }
            let output = build::emit_c(program, &unit.map, CTarget::Native, mode, false)?;
            let cc = build::need_cc(kind, opts)?;
            let (before, after) = build::cc_flags(&cc, mode, opts, &program.std_modules);
            let foreign = build::foreign_inputs(&cc, &before, opts);
            let parts = [output.source.as_str(), &before.join("\0"), &after.join("\0"), &cc.fingerprint(), &foreign, VERSION];
            let file = entry(&dir, &parts, std::env::consts::EXE_SUFFIX);
            if !cache::claim(&file) {
                build::compile_c(&cc, &output.source, &before, &after, &file, opts)?;
                cache::trim(&dir);
            }
            Ok(Runnable { file, engine: None, quick: false })
        }
    }
}

/// Writes a cache entry so that other processes never see half of it.
fn write_new(path: &Path, data: &[u8]) -> Result<(), i32> {
    let part = path.with_extension(format!("part{}", std::process::id()));
    build::write_file(&part, data)?;
    std::fs::rename(&part, path).map_err(|e| {
        let path = path.display();
        ui::error(&tr!("cannot write {path}: {e}", "tidak bisa menulis {path}: {e}"));
        EXIT_COMPILE_ERROR
    })
}

fn cannot_start(program: &Path, e: &std::io::Error) -> i32 {
    let program = program.display();
    ui::error(&tr!("cannot start {program}: {e}", "tidak bisa menjalankan {program}: {e}"));
    EXIT_COMPILE_ERROR
}

/// `wear run game.wr --release` gives `--release` to the program. When the program never reads its arguments, it
/// was meant for wear.
fn warn_about_misplaced_options(opts: &Opts, unit: &Unit) {
    let known: Vec<&str> = opts.args.iter().map(String::as_str).filter(|a| args::is_known(a)).collect();
    if !known.is_empty() && unit.program().is_ok_and(|p| !p.dump().contains("args()")) {
        let options = known.join(" ");
        ui::note(&tr!(
            "{options} went to the program, which does not read its arguments; options of wear go before the file name",
            "{options} masuk ke program, yang tidak membaca argumennya; opsi wear ditulis sebelum nama berkas"
        ));
    }
}

pub fn run(opts: &Opts) -> Result<i32, i32> {
    let path = main_file(opts)?;
    let start = Instant::now();
    if let Some(file) = again::find(&path, opts) {
        if opts.verbose {
            ui::note(&format!("unchanged, total {:.1?}: {}", start.elapsed(), file.display()));
        }
        return start_program(Runnable { file, engine: None, quick: true }, opts);
    }
    let kind = run_kind(opts)?;
    let before = again::before();
    let unit = front::compile_file(&path, kind.sema_target(opts), opts.dialect.as_deref())?;
    clock::step("check");
    let front_time = start.elapsed();
    warn_about_misplaced_options(opts, &unit);
    let runnable = prepare(&unit, &kind, opts.mode.unwrap_or_default(), opts)?;
    if opts.verbose {
        let (total, file) = (start.elapsed(), runnable.file.display());
        ui::note(&format!("front end {front_time:.1?}, total {total:.1?}: {file}"));
    }
    if unit.diags.is_empty() && runnable.quick {
        again::remember(&path, opts, &unit.inputs, &before, &runnable.file);
    }
    drop(unit);
    start_program(runnable, opts)
}

fn start_program(runnable: Runnable, opts: &Opts) -> Result<i32, i32> {
    clock::step("write");
    clock::show();
    if opts.no_run {
        ui::outln(&runnable.file.display().to_string());
        return Ok(0);
    }
    proc::run_in_place(runnable.command(&opts.args)).map_err(|e| cannot_start(&runnable.file, &e))
}

// -------------------------------------------------------------------- watch

/// Modification times of files; None for missing ones.
pub fn stamps(files: &[PathBuf]) -> Vec<Option<SystemTime>> {
    files.iter().map(|f| f.metadata().and_then(|m| m.modified()).ok()).collect()
}

pub fn watch(opts: &Opts) -> Result<i32, i32> {
    let path = main_file(opts)?;
    let kind = run_kind(opts)?;
    let shown = path.display();
    loop {
        // Taken before reading, so that a change during compilation is noticed.
        let mut inputs = vec![path.clone()];
        let mut before = stamps(&inputs);
        let mut child = None;
        match front::compile_file(&path, kind.sema_target(opts), opts.dialect.as_deref()) {
            Err(_) => {}
            Ok(unit) => {
                warn_about_misplaced_options(opts, &unit);
                let first = before[0];
                inputs = unit.inputs.clone();
                before = stamps(&inputs);
                before[0] = first;
                if let Ok(runnable) = prepare(&unit, &kind, opts.mode.unwrap_or_default(), opts) {
                    let mut cmd = runnable.command(&opts.args);
                    child = cmd.spawn().map_err(|e| cannot_start(&runnable.file, &e)).ok();
                }
            }
        }
        loop {
            std::thread::sleep(Duration::from_millis(150));
            if let Some(process) = &mut child {
                if let Ok(Some(status)) = process.try_wait() {
                    let code = proc::status_code(status);
                    ui::note(&tr!(
                        "finished with status {code}; waiting for changes to {shown} (Ctrl+C to stop)",
                        "selesai dengan status {code}; menunggu perubahan {shown} (Ctrl+C untuk berhenti)"
                    ));
                    child = None;
                }
            }
            if stamps(&inputs) != before {
                break;
            }
        }
        if let Some(mut process) = child {
            let _ = process.kill();
            let _ = process.wait();
        }
        // Editors may write a file in several steps.
        std::thread::sleep(Duration::from_millis(50));
        ui::note(&tr!("{shown} changed, running again", "{shown} berubah, dijalankan lagi"));
    }
}

// -------------------------------------------------------------------- bench

pub fn bench(opts: &Opts) -> Result<i32, i32> {
    let path = main_file(opts)?;
    let kind = run_kind(opts)?;
    let count = opts.count.unwrap_or(10).max(1);
    // Optimised, unless only the built-in code generator is there.
    let quick = kind == Kind::Native && kilat::wanted(&kind, Mode::Quick, opts) && toolchain::native_cc(None).is_none();
    let mode = opts.mode.unwrap_or(if quick { Mode::Quick } else { Mode::Release });
    let start = Instant::now();
    let unit = front::compile_file(&path, kind.sema_target(opts), opts.dialect.as_deref())?;
    let runnable = prepare(&unit, &kind, mode, opts)?;
    let built = start.elapsed();
    let mut times = vec![];
    for _ in 0..count {
        let mut cmd = runnable.command(&opts.args);
        cmd.stdin(Stdio::null()).stdout(Stdio::null());
        let start = Instant::now();
        let status = cmd.status().map_err(|e| cannot_start(&runnable.file, &e))?;
        times.push(start.elapsed());
        let code = proc::status_code(status);
        if code != 0 {
            ui::error(&tr!("the program ended with status {code}", "program berakhir dengan status {code}"));
            return Err(EXIT_COMPILE_ERROR);
        }
    }
    times.sort();
    let ms = |d: Duration| format!("{:.2} ms", d.as_secs_f64() * 1000.0);
    let middle = times.len() / 2;
    let median = if times.len() % 2 == 1 { times[middle] } else { (times[middle - 1] + times[middle]) / 2 };
    let mean = times.iter().sum::<Duration>() / times.len() as u32;
    let shown = path.display();
    ui::outln(&tr!("{shown}: {count} runs, built in {}", "{shown}: {count} kali, dibangun dalam {}", ms(built)));
    ui::outln(&tr!(
        "  min {}   median {}   mean {}   max {}",
        "  min {}   median {}   rata-rata {}   maks {}",
        ms(times[0]),
        ms(median),
        ms(mean),
        ms(times[times.len() - 1])
    ));
    Ok(0)
}
