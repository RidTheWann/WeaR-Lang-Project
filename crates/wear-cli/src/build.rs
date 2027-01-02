//! From a compiled program to files: C, native code, wasm, JavaScript, web pages.

use crate::args::{Mode, Opts};
use crate::front::{self, EXIT_COMPILE_ERROR, EXIT_INTERNAL, EXIT_USAGE};
use crate::support::{self, Os};
use crate::toolchain::{self, Cc};
use crate::ui::{self, tr};
use crate::{cache, proc};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;
use wear_backend_c::{COptions, COutput, CTarget};
use wear_backend_js::{JsOptions, JsOutput};
use wear_ir::Program;
use wear_sema::Target;
use wear_syntax::source::SourceMap;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Kind {
    Native,
    /// Native code for another operating system, a name in [`toolchain::SYSTEMS`].
    System(String),
    C,
    Js,
    Wasm,
    Web,
}

impl Kind {
    pub fn parse(name: Option<&str>) -> Result<Kind, String> {
        Ok(match name.map(str::to_ascii_lowercase).as_deref() {
            None | Some("native") => Kind::Native,
            Some("js" | "javascript" | "node") => Kind::Js,
            Some("wasm" | "wasm32") => Kind::Wasm,
            Some("web" | "html") => Kind::Web,
            Some("c") => Kind::C,
            Some(name) if toolchain::SYSTEMS.iter().any(|s| s.0 == name) => Kind::System(name.to_string()),
            Some(name) => {
                return Err(tr!(
                    "unknown target '{name}'; use native, js, wasm, web, c, windows, linux, linux-arm64, macos or macos-x64",
                    "target '{name}' tidak dikenal; gunakan native, js, wasm, web, c, windows, linux, linux-arm64, macos atau macos-x64"
                ))
            }
        })
    }

    /// The semantic target. `--wasm` selects the wasm backend for web pages.
    pub fn sema_target(&self, opts: &Opts) -> Target {
        match self {
            Kind::Native | Kind::System(_) | Kind::C => Target::Native,
            Kind::Wasm => Target::Wasm,
            Kind::Web if opts.wasm => Target::Wasm,
            Kind::Js | Kind::Web => Target::Js,
        }
    }
}

// ------------------------------------------------------------ source output

/// Reports what only this target rejects, such as an exported function that takes a list.
pub fn emit_c(program: &Program, map: &SourceMap, target: CTarget, mode: Mode, lib: bool) -> Result<COutput, i32> {
    emit_c_for(program, map, COptions { target, debug: mode == Mode::Debug, lib, portable: false })
}

/// C source for the user, who may compile it with other options than [`cc_flags`].
pub fn emit_portable_c(program: &Program, map: &SourceMap, mode: Mode, lib: bool) -> Result<COutput, i32> {
    emit_c_for(program, map, COptions { target: CTarget::Native, debug: mode == Mode::Debug, lib, portable: true })
}

fn emit_c_for(program: &Program, map: &SourceMap, options: COptions) -> Result<COutput, i32> {
    let problems = wear_backend_c::check(program, map, &options);
    if !problems.is_empty() {
        ui::err(&front::render_all(map, &problems, ui::stderr_color()));
        return Err(EXIT_COMPILE_ERROR);
    }
    let mut output = wear_backend_c::emit(program, map, &options);
    if options.target == CTarget::Native {
        output.source = support::append_c(output.source, &program.std_modules);
    }
    Ok(output)
}

pub fn emit_js(program: &Program, map: &SourceMap, lib: bool) -> JsOutput {
    let mut output = wear_backend_js::emit(program, map, &JsOptions { lib });
    output.code = support::prepend_js(wear_backend_js::gpu::table(program) + &output.code, &program.std_modules);
    output
}

// ---------------------------------------------------------------- C compiler

/// Inlines only what the runtime marks as `inline`. Compiles a quarter faster than the default, for programs
/// that are less than a tenth slower.
const QUICK_INLINING: &str = "-finline-hint-functions";

/// clang stops at 256 brackets inside each other. Deep blocks with a long expression inside can have more.
const DEEP_BRACKETS: &str = "-fbracket-depth=1000";

/// Flags for the C compiler; the second list goes after the source file.
pub fn cc_flags(cc: &Cc, mode: Mode, opts: &Opts, modules: &[String]) -> (Vec<String>, Vec<String>) {
    // Contraction to fused multiply-add is off so that every machine computes the same digits.
    let mut before: Vec<String> =
        ["-std=gnu11", "-w", "-fwrapv", "-fno-math-errno", "-ffp-contract=off"].map(String::from).to_vec();
    let mut add = |flags: &[&str]| before.extend(flags.iter().map(|f| f.to_string()));
    match mode {
        Mode::Quick => add(&["-O1"]),
        Mode::Debug => add(&["-O1", "-g"]),
        Mode::Release if opts.minimal => add(&["-Os", "-ffunction-sections", "-fdata-sections"]),
        Mode::Release => add(&["-O3"]),
    }
    if cc.is_gcc {
        // gcc 15.2 draws wrong conclusions from it: `int64_t n = w > 2 ? w : 2;`, given to a function that
        // tests `n >= 9`, is false for 10 (tests/run/int_bits_across_calls.wr).
        add(&["-fno-ipa-bit-cp"]);
    }
    if cc.is_gcc && mode == Mode::Release {
        // Only affects which floating point exception flags are raised; WeaR cannot read them.
        add(&["-fno-trapping-math"]);
    }
    if cc.is_clang {
        add(&[DEEP_BRACKETS]);
    }
    if cc.is_clang && mode == Mode::Quick {
        add(&[QUICK_INLINING]);
    }
    if opts.native_cpu {
        add(&["-march=native"]);
    }
    if opts.lib {
        add(&["-shared"]);
        if cc.os != Os::Windows {
            add(&["-fPIC"]);
        }
    }
    let mut after = vec![];
    if opts.minimal {
        after.extend(match cc.os {
            Os::Macos => ["-Wl,-dead_strip", "-Wl,-x"],
            Os::Windows if cc.is_msvc => ["-Wl,/OPT:REF", "-Wl,/OPT:ICF"],
            _ => ["-Wl,--gc-sections", "-s"],
        });
    }
    if cc.os == Os::Windows {
        // As much stack as on the other systems; the default is 1 or 2 MB.
        after.push(if cc.is_msvc { "-Wl,/STACK:8388608" } else { "-Wl,--stack,8388608" });
        if !cc.is_msvc {
            // Otherwise the program needs the compiler's own DLLs on the user's machine.
            after.push("-static");
        }
    } else {
        after.push("-lm");
    }
    let mut after: Vec<String> = after.into_iter().map(String::from).collect();
    after.extend(opts.libs.iter().map(|l| format!("-l{l}")));
    after.extend(support::link_args(modules, cc.os));
    // Last, so that they win over the defaults.
    before.extend(opts.cflags.iter().cloned());
    (before, after)
}

const CC_LIMIT: Duration = Duration::from_secs(600);

/// Directory for intermediate files.
fn scratch_dir() -> PathBuf {
    cache::dir().unwrap_or_else(std::env::temp_dir)
}

/// What the C compiler reads besides the generated code: the files in `--cflags`, C sources together with the headers
/// they include, and the libraries. A program in the cache is only right as long as none of them changed.
pub fn foreign_inputs(cc: &Cc, flags: &[String], opts: &Opts) -> String {
    let mut words = opts.cflags.clone();
    words.extend(opts.libs.iter().map(|l| format!("-l{l}")));
    let path_var = std::env::var_os("LIBRARY_PATH").unwrap_or_default();
    let mut dirs: Vec<PathBuf> = std::env::split_paths(&path_var).collect();
    dirs.push("/usr/local/lib".into());
    let (mut found, mut libs, mut has_source): (Vec<PathBuf>, Vec<&str>, bool) = (vec![], vec![], false);
    for (i, word) in words.iter().enumerate() {
        // `-Ldir` or `-L dir`
        let value = |flag: &str| match word.strip_prefix(flag) {
            Some("") => words.get(i + 1).map(String::as_str),
            rest => rest,
        };
        if let Some(dir) = value("-L") {
            dirs.push(dir.into());
        } else if let Some(name) = value("-l") {
            libs.push(name);
        } else {
            // Also `@options.txt` and `-Wl,-T,script.ld`.
            let pieces = std::iter::once(word.as_str()).chain(word.split([',', '=', '@']));
            for path in pieces.map(Path::new).filter(|p| p.is_file()) {
                has_source |= path.extension().is_some_and(|e| ["c", "C", "cc", "cpp", "cxx", "m", "s", "S"].iter().any(|s| e == *s));
                found.push(path.to_path_buf());
            }
        }
    }
    for name in libs {
        let names = match name.strip_prefix(':') {
            Some(file) => vec![file.to_string()],
            None => [("lib", ".a"), ("lib", ".so"), ("lib", ".dylib"), ("lib", ".dll.a"), ("", ".lib"), ("", ".dll")]
                .map(|(before, after)| format!("{before}{name}{after}"))
                .to_vec(),
        };
        found.extend(dirs.iter().flat_map(|d| names.iter().map(|n| d.join(n))).filter(|p| p.is_file()));
    }
    let mut out: String = found.iter().map(|p| toolchain::fingerprint(p) + "\n").collect();
    if has_source {
        let mut cmd = cc.command();
        cmd.args(flags).arg("-E");
        if let Ok(got) = proc::capture(cmd, b"", CC_LIMIT) {
            out += &cache::key(&[&got.stdout]);
        }
    }
    out
}

/// Compiles C text to `out`. The result appears under its final name only when it is complete, so
/// other processes never see half a file and a running program can be replaced.
pub fn compile_c(cc: &Cc, source: &str, before: &[String], after: &[String], out: &Path, opts: &Opts) -> Result<(), i32> {
    static COUNTER: AtomicU32 = AtomicU32::new(0);
    // A linker may write the name of its output into it (DLLs), so the temporary part is the directory. One that is
    // there already belongs to a process that was killed, or to one in another container with the same number.
    let (id, part) = loop {
        let id = format!("{}-{}", std::process::id(), COUNTER.fetch_add(1, Ordering::Relaxed));
        let part = out.with_file_name(format!(".wear-{id}.part"));
        match fs::create_dir(&part) {
            Ok(()) => break (id, part),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(cannot_write(out, &e)),
        }
    };
    let stem = out.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let c_name = format!("{stem}-{id}.c");
    let c_file = scratch_dir().join(&c_name);
    let made = part.join(out.file_name().unwrap_or_default());
    let done = write_file(&c_file, source.as_bytes()).and_then(|_| {
        let mut cmd = cc.command();
        cmd.args(before).arg("-o").arg(&made).arg(&c_file).args(after);
        let shown = show_command(&cmd).replace(&*made.to_string_lossy(), &out.to_string_lossy());
        let got = proc::capture(cmd, b"", CC_LIMIT).map_err(|e| {
            let program = cc.program.display();
            ui::error(&tr!("cannot start the C compiler {program}: {e}", "tidak bisa menjalankan kompiler C {program}: {e}"));
            EXIT_COMPILE_ERROR
        })?;
        if got.code == Some(0) { move_result(&made, out) } else { Err(explain_failure(cc, &got.err(), &c_file, &shown, opts)) }
    });
    let _ = fs::remove_dir_all(&part);
    // The C file of an internal error is evidence.
    if done != Err(EXIT_INTERNAL) {
        let _ = fs::remove_file(&c_file);
    }
    done
}

/// Moves the program and what the linker made for it: debug information, the import library of a DLL.
fn move_result(made: &Path, out: &Path) -> Result<(), i32> {
    let mut name = made.file_name().unwrap_or_default().to_os_string();
    if !made.exists() {
        // Some linkers (mingw) add the extension on their own.
        name.push(".exe");
    }
    fs::rename(made.with_file_name(&name), out).map_err(|e| cannot_write(out, &e))?;
    let others = made.parent().and_then(|dir| fs::read_dir(dir).ok()).into_iter().flatten().flatten();
    for other in others {
        let target = out.with_file_name(other.file_name());
        if other.path().is_dir() {
            let _ = fs::remove_dir_all(&target);
        }
        let _ = fs::rename(other.path(), target);
    }
    Ok(())
}

/// Tells mistakes in the options of the user and problems of the machine from C code that we should not have made.
/// Returns the exit status.
fn explain_failure(cc: &Cc, text: &str, c_file: &Path, command: &str, opts: &Opts) -> i32 {
    if let Some(symbol) = link_problem(text) {
        ui::error(&tr!("the program could not be linked: {symbol}", "program tidak bisa ditautkan: {symbol}"));
        ui::help(&tr!(
            "name the library that defines it with -l, or check the symbol of the `extern c` function",
            "sebutkan pustaka yang mendefinisikannya dengan -l, atau periksa simbol fungsi `luar c`"
        ));
        return EXIT_COMPILE_ERROR;
    }
    if let Some(line) = text.lines().find(|l| l.contains("fatal error:") && (l.contains("file not found") || l.contains("No such file"))) {
        if line.contains(&*c_file.to_string_lossy()) {
            ui::error(&tr!("the C compiler does not find the C library: {line}", "kompiler C tidak menemukan pustaka C: {line}"));
            ui::help(&tr!("on Debian and Ubuntu: apt install libc6-dev", "di Debian dan Ubuntu: apt install libc6-dev"));
            return EXIT_COMPILE_ERROR;
        }
    }
    let lines: Vec<&str> = text.lines().collect();
    let lines = format!("{}\n", lines[..lines.len().min(20)].join("\n"));
    if !blames_generated_code(text, c_file, !opts.cflags.is_empty()) {
        if opts.cflags.is_empty() {
            let program = cc.program.display();
            ui::error(&tr!("the C compiler {program} failed", "kompiler C {program} gagal"));
        } else {
            ui::error(&tr!(
                "the C compiler rejected a file or an option of --cflags",
                "kompiler C menolak berkas atau opsi dari --cflags"
            ));
        }
        ui::err(&lines);
        return EXIT_COMPILE_ERROR;
    }
    let c_path = c_file.display();
    ui::error(&tr!(
        "internal compiler error: the C compiler rejected the generated code",
        "galat internal kompiler: kompiler C menolak kode yang dihasilkan"
    ));
    ui::err(&lines);
    ui::note(&tr!("generated C file: {c_path}", "berkas C yang dihasilkan: {c_path}"));
    ui::note(&tr!("command: {command}", "perintah: {command}"));
    ui::help(&tr!(
        "this is a bug in WeaR, please report it with your program",
        "ini kesalahan di WeaR, mohon laporkan beserta program Anda"
    ));
    EXIT_INTERNAL
}

/// Messages about the generated code name its file; linkers name an object file that is called alike.
fn blames_generated_code(text: &str, c_file: &Path, user_files: bool) -> bool {
    let name = c_file.file_stem().unwrap_or_default().to_string_lossy();
    // A function that is defined twice is in the user's C file, too.
    let twice = user_files && ["multiple definition of", "duplicate symbol"].iter().any(|t| text.contains(t));
    text.contains(&*name) && !twice && !text.contains("No space left on device")
}

/// The missing symbol or library, when that is why the C compiler failed.
fn link_problem(stderr: &str) -> Option<String> {
    if stderr.contains(": error: ") && !stderr.contains("ld") {
        return None;
    }
    let line = stderr.lines().find(|l| {
        ["undefined reference to", "undefined symbol", "cannot find -l", "unable to find library", "library not found", "Undefined symbols", "library '"]
            .iter()
            .any(|t| l.contains(t))
    })?;
    // Undefined names of the runtime are our own fault, not the user's.
    if stderr.contains("wr_") && !stderr.contains("find") {
        return None;
    }
    let text = ["undefined reference to", "undefined symbol", "cannot find", "unable to find", "library not found"]
        .iter()
        .find_map(|t| line.find(t).map(|at| &line[at..]))
        .unwrap_or(line);
    Some(text.trim().to_string())
}

fn show_command(cmd: &std::process::Command) -> String {
    std::iter::once(cmd.get_program())
        .chain(cmd.get_args())
        .map(|w| {
            let w = w.to_string_lossy();
            if w.contains([' ', '"', '\'', '$']) { format!("'{}'", w.replace('\'', "'\\''")) } else { w.into_owned() }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn cannot_write(path: &Path, e: &std::io::Error) -> i32 {
    let path = path.display();
    ui::error(&tr!("cannot write {path}: {e}", "tidak bisa menulis {path}: {e}"));
    EXIT_COMPILE_ERROR
}

/// Writes an executable. It appears under its name only when it is complete, and one that is running can be replaced.
pub fn write_program(path: &Path, code: &[u8]) -> Result<(), i32> {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let part = path.with_file_name(format!(".{name}-{}.part", std::process::id()));
    let mut options = fs::File::options();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o777);
    let written = options.open(&part).and_then(|mut f| std::io::Write::write_all(&mut f, code));
    if written.is_ok() {
        // Linux writes a file to the disk before it puts it in the place of another one, and that would take longer than
        // the compiler does.
        let _ = fs::remove_file(path);
    }
    written.and_then(|_| fs::rename(&part, path)).map_err(|e| {
        let _ = fs::remove_file(&part);
        cannot_write(path, &e)
    })
}

pub fn write_file(path: &Path, data: &[u8]) -> Result<(), i32> {
    fs::write(path, data).map_err(|e| cannot_write(path, &e))
}

/// Finds the C compiler for a target or explains what to install.
pub fn need_cc(kind: &Kind, opts: &Opts) -> Result<Cc, i32> {
    let requested = opts.cc.as_deref();
    let found = match kind {
        Kind::System(name) => toolchain::system_cc(name, requested),
        Kind::Wasm | Kind::Web => toolchain::wasm_cc(requested),
        _ => toolchain::native_cc(requested),
    };
    if let Some(cc) = found {
        if cc.cross && opts.native_cpu {
            ui::error(&tr!("--native-cpu only makes sense for this machine", "--native-cpu hanya berlaku untuk mesin ini"));
            return Err(EXIT_USAGE);
        }
        return Ok(cc);
    }
    if let Some(name) = requested {
        ui::error(&tr!("C compiler '{name}' not found", "kompiler C '{name}' tidak ditemukan"));
        return Err(EXIT_USAGE);
    }
    match kind {
        Kind::System(name) => {
            ui::error(&tr!("no C compiler for {name} found", "tidak ada kompiler C untuk {name}"));
            if name == "windows" {
                ui::help(&tr!(
                    "install zig, or mingw-w64 (Debian/Ubuntu: apt install gcc-mingw-w64)",
                    "pasang zig, atau mingw-w64 (Debian/Ubuntu: apt install gcc-mingw-w64)"
                ));
            } else {
                ui::help(&tr!("install zig: it can compile for {name}", "pasang zig: zig bisa mengompilasi untuk {name}"));
            }
        }
        Kind::Wasm | Kind::Web => {
            ui::error(&tr!(
                "the wasm target needs clang with wasm support",
                "target wasm membutuhkan clang dengan dukungan wasm"
            ));
            ui::help(&tr!(
                "install clang and lld (Debian/Ubuntu: apt install clang lld), or use --target js",
                "pasang clang dan lld (Debian/Ubuntu: apt install clang lld), atau gunakan --target js"
            ));
        }
        _ => {
            ui::error(&tr!("no C compiler found", "kompiler C tidak ditemukan"));
            let what = match Os::host() {
                Os::Macos => "xcode-select --install",
                Os::Windows => "winget install LLVM.LLVM",
                Os::Linux => "apt install clang",
            };
            ui::help(&tr!(
                "install clang or gcc ({what}), or use --target js",
                "pasang clang atau gcc ({what}), atau gunakan --target js"
            ));
        }
    }
    Err(EXIT_COMPILE_ERROR)
}

// --------------------------------------------------------------------- wasm

/// The stack comes first in memory, so that its overflow traps instead of overwriting data; the loader
/// recognises that by the exported stack pointer.
const WASM_FLAGS: &[&str] = &[
    "-DWR_WASM",
    "-nostdlib",
    "-ffreestanding",
    "-mbulk-memory",
    "-msign-ext",
    "-mnontrapping-fptoint",
    "-mmutable-globals",
    "-Wl,--no-entry",
    "-Wl,--stack-first",
    "-Wl,-z,stack-size=4194304",
    "-Wl,--export=__stack_pointer",
];

/// Flags for the C output of the wasm target.
pub fn wasm_flags(mode: Mode, opts: &Opts) -> Vec<String> {
    let level = match mode {
        Mode::Quick | Mode::Debug => "-O1",
        Mode::Release if opts.minimal => "-Oz",
        Mode::Release => "-O3",
    };
    let mut flags: Vec<String> =
        ["-std=gnu11", "-w", "-fwrapv", "-fno-math-errno", "-ffp-contract=off", DEEP_BRACKETS, level].map(String::from).to_vec();
    flags.extend(WASM_FLAGS.iter().map(|f| f.to_string()));
    match mode {
        Mode::Release => flags.push("-msimd128".into()),
        Mode::Quick => flags.push(QUICK_INLINING.into()),
        Mode::Debug => {}
    }
    flags.push(if mode == Mode::Debug { "-g".into() } else { "-Wl,--strip-all".into() });
    flags.extend(opts.cflags.iter().cloned());
    flags
}

pub fn wasm_linker() -> Option<PathBuf> {
    std::iter::once("wasm-ld".to_string())
        .chain((14..=24).rev().map(|v| format!("wasm-ld-{v}")))
        .find_map(|n| toolchain::find_program(&n))
}

pub fn base64(data: &[u8]) -> String {
    const DIGITS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let n = (chunk[0] as u32) << 16 | (*chunk.get(1).unwrap_or(&0) as u32) << 8 | *chunk.get(2).unwrap_or(&0) as u32;
        for i in 0..4 {
            let digit = DIGITS[(n >> (18 - 6 * i) & 63) as usize] as char;
            out.push(if i <= chunk.len() { digit } else { '=' });
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_vectors() {
        for (plain, coded) in [("", ""), ("f", "Zg=="), ("fo", "Zm8="), ("foo", "Zm9v"), ("foobar", "Zm9vYmFy")] {
            assert_eq!(base64(plain.as_bytes()), coded);
        }
        assert_eq!(base64(&[0xff, 0xfe, 0xfd]), "//79");
    }

    #[test]
    fn link_errors_are_told_apart_from_compiler_bugs() {
        let ld = "/usr/bin/ld: /tmp/a.o: in function `main':\na.c:(.text+0x5): undefined reference to `nope'\ncollect2: error: ld returned 1 exit status";
        assert_eq!(link_problem(ld).as_deref(), Some("undefined reference to `nope'"));
        assert_eq!(
            link_problem("/usr/bin/ld: cannot find -lfoo: No such file or directory\nclang: error: linker command failed").as_deref(),
            Some("cannot find -lfoo: No such file or directory")
        );
        assert_eq!(link_problem("a.c:3:4: error: expected ';'"), None);
        assert_eq!(link_problem("ld: undefined reference to `wr_missing'"), None);
    }

    #[test]
    fn failures_that_are_not_about_the_generated_code() {
        let c = Path::new("/tmp/app-12-0.c");
        assert!(blames_generated_code("/tmp/app-12-0.c:3:4: error: expected ';'", c, true));
        assert!(blames_generated_code("ld: /tmp/app-12-0-a1b2.o: undefined reference to `wr_missing'", c, true));
        assert!(!blames_generated_code("bad.c:1:9: error: expected expression", c, true));
        assert!(!blames_generated_code("clang: error: no such file or directory: 'none.c'", c, true));
        assert!(!blames_generated_code("ld: b.o: in function `main': multiple definition of `main'; app-12-0.o: first defined here", c, true));
    }

    #[test]
    fn target_names() {
        assert_eq!(Kind::parse(None), Ok(Kind::Native));
        assert_eq!(Kind::parse(Some("windows")), Ok(Kind::System("windows".into())));
        assert!(Kind::parse(Some("amiga")).is_err());
    }
}
