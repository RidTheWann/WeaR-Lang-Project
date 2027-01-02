//! Compiles `runtime/c/kilat.c`. Part of the build script and, for the variant that tests use, of the crate itself.

use super::{elf, pe};
use std::fmt::Write;
use std::path::Path;
use std::process::Command;

/// Where the data of a program goes: `WRK_DATA_BASE` in `kilat.h`. Its code follows on the next page. Generated code
/// contains such addresses, so they are the same on all systems and do not depend on the runtime, which lies below.
pub const DATA_BASE: u32 = 0x80_0000;

/// See the top of `runtime/c/kilat.c`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[allow(dead_code)] // the build script makes all but one, the crate that one
pub enum Variant {
    /// On top of libc and libm.
    Full,
    /// On top of system calls.
    Core,
    /// Like `Full`, and finds mistakes in the counting of references.
    Checked,
    /// For Windows, on top of `kernel32.dll`.
    Windows,
    /// For Windows, with everything.
    WindowsFull,
}

impl Variant {
    fn is_windows(self) -> bool {
        matches!(self, Variant::Windows | Variant::WindowsFull)
    }
}

/// A C compiler and the options that belong to it.
#[derive(Debug)]
pub struct Cc {
    words: Vec<String>,
    is_gcc: bool,
}

/// A program for which a compiler needs the headers and the libraries of Linux, and one for which it needs nothing.
const WITH_LIBC: &str = "#include <math.h>\n#include <stdio.h>\nint main(void) { return puts(\"\") < 0; }\n";
const WITHOUT: &str = "void _start(void) { for (;;) { } }\n";

impl Cc {
    /// The first of `commands` that can make a program for x86-64 Linux, or with `bare` at least one that uses no
    /// library. Each is a program and maybe some options. What it makes in `dir` to show it stays there.
    pub fn find(commands: &[Vec<String>], bare: bool, dir: &Path) -> Option<Cc> {
        let (text, options): (_, &[&str]) = match bare {
            true => (WITHOUT, &["-no-pie", "-static", "-nostdlib"]),
            false => (WITH_LIBC, &["-no-pie", "-lm"]),
        };
        let source = dir.join("probe.c");
        std::fs::write(&source, text).ok()?;
        commands.iter().find_map(|words| {
            let cc = Cc { words: words.clone(), is_gcc: !version(words)?.contains("clang") };
            let program = dir.join("probe");
            cc.run(options, &source, &program).ok()?;
            let file = std::fs::read(program).ok()?;
            elf::is_x86_64(&file).then_some(cc)
        })
    }

    fn run<S: AsRef<str>>(&self, options: &[S], source: &Path, program: &Path) -> Result<(), String> {
        let mut command = Command::new(&self.words[0]);
        // Libraries count only behind the file that needs them.
        let (after, before): (Vec<&str>, Vec<&str>) =
            options.iter().map(S::as_ref).partition(|o| o.starts_with("-l"));
        command.args(&self.words[1..]).args(before).arg(source).args(after).arg("-o").arg(program);
        let output = command.output().map_err(|e| format!("{}: {e}", self.words[0]))?;
        if output.status.success() {
            return Ok(());
        }
        Err(format!("{command:?}\n{}", String::from_utf8_lossy(&output.stderr).trim_end()))
    }

    /// The options for a variant of the runtime, whose source is in the folder `runtime`.
    pub fn options(&self, variant: Variant, runtime: &Path) -> Vec<String> {
        // Like the C backend does for the same code; rounding must not depend on the backend.
        let mut options = vec!["-std=gnu11", "-w", "-fwrapv", "-fno-math-errno", "-ffp-contract=off", "-msse4.1"];
        options.extend(["-fno-pie", "-no-pie", "-fno-asynchronous-unwind-tables"]);
        // Some distributions switch these on. The code of the program has none of them either.
        options.extend(["-fno-stack-protector", "-fcf-protection=none", "-U_FORTIFY_SOURCE"]);
        if self.is_gcc {
            options.extend(["-fno-ipa-bit-cp", "-fno-trapping-math"]); // see cc_flags in wear-cli
        }
        options.extend(match variant {
            Variant::Full => ["-O2"].as_slice(),
            Variant::Core => ["-O2", "-DWRK_CORE", "-static", "-nostdlib"].as_slice(),
            Variant::Windows => ["-O2", "-static", "-nostdlib"].as_slice(),
            Variant::WindowsFull => ["-O2", "-DWRK_WINDOWS_FULL", "-static", "-nostdlib"].as_slice(),
            Variant::Checked => {
                const WRAP: &str = "-Wl,--wrap=malloc,--wrap=calloc,--wrap=realloc,--wrap=free";
                ["-O1", "-DWRK_CHECKED", "-DWR_DEBUG", "-DWR_LIBC_MALLOC", WRAP].as_slice()
            }
        });
        // Only what the names need.
        options.extend(["-ffunction-sections", "-fdata-sections", "-Wl,--gc-sections", "-Wl,-u,wrk_names"]);
        // For a quick start: few segments, little work for the dynamic linker, and the small variables next to each
        // other instead of between big buffers, so that fewer pages are touched.
        options.extend(["-Wl,-z,noseparate-code", "-Wl,-z,norelro", "-Wl,-z,lazy", "-Wl,--hash-style=gnu"]);
        options.extend(["-Wl,--sort-section=alignment", "-Wl,--build-id=none"]);
        let mut options: Vec<String> = options.into_iter().map(String::from).collect();
        let mut add = |more: &[&str]| options.extend(more.iter().map(|o| o.to_string()));
        if variant.is_windows() {
            add(&["-DWRK_WINDOWS", "-D_WIN32", "-fshort-wchar", "-nostdinc"]);
            add(&["-U__linux__", "-U__linux", "-Ulinux", "-U__gnu_linux__", "-U__unix__", "-U__unix", "-Uunix"]);
            // The system may use the stack below `rsp` at any time. It makes the stack longer when the next page is
            // touched, and only the next one.
            add(&["-mno-red-zone", "-fstack-clash-protection"]);
            if let Some(headers) = self.headers() {
                add(&["-isystem", &headers]);
            }
            add(&["-I", &slashes(&runtime.join("windows"))]);
            add(&[&format!("-Wl,{}={:#x}", self.base_option(), pe::RUNTIME_BASE)]);
            for name in [pe::IMPORT_NAMES, pe::IMPORT_TABLE] {
                add(&[&format!("-Wl,-u,{name}")]);
            }
            return options;
        }
        add(&["-fno-stack-clash-protection", "-Wl,--as-needed", &format!("-Wl,-u,{}", elf::HEADERS)]);
        if variant != Variant::Core {
            add(&["-ldl", "-lm"]);
        }
        options
    }

    /// What the program prints on one line.
    fn ask(&self, question: &str) -> Option<String> {
        let output = Command::new(&self.words[0]).args(&self.words[1..]).arg(question).output().ok()?;
        let text = String::from_utf8_lossy(&output.stdout).trim().to_string();
        (output.status.success() && !text.is_empty()).then_some(text)
    }

    /// The folder with the headers of the compiler itself, such as `stdarg.h` and `emmintrin.h`.
    fn headers(&self) -> Option<String> {
        if self.is_gcc {
            return self.ask("-print-file-name=include");
        }
        Some(slashes(&Path::new(&self.ask("-print-resource-dir")?).join("include")))
    }

    /// The option of its linker for the address of the program.
    fn base_option(&self) -> &'static str {
        let is_lld = self.ask("-Wl,--version").is_some_and(|text| text.contains("LLD"));
        if is_lld { "--image-base" } else { "-Ttext-segment" }
    }

    /// Writes the executable `program` with the runtime. See [`source`].
    pub fn compile(&self, variant: Variant, runtime: &Path, source: &Path, program: &Path) -> Result<(), String> {
        self.run(&self.options(variant, runtime), source, program)
    }
}

/// What a command says about its version.
fn version(words: &[String]) -> Option<String> {
    let output = Command::new(words.first()?).args(&words[1..]).arg("--version").output().ok()?;
    Some(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// A path as it can stand in C code and in options on all systems.
fn slashes(path: &Path) -> String {
    path.display().to_string().replace('\\', "/")
}

/// The C file to compile: the runtime in the folder `runtime`, a table of the addresses of `names`, and room for the
/// program headers. `None` stands for a name that this variant does not have.
pub fn source<'a>(variant: Variant, runtime: &Path, names: impl Iterator<Item = Option<&'a str>>) -> String {
    let path = slashes(&runtime.join("kilat.c"));
    let mut s = format!("static const char wrk_missing = 1;\n#include \"{path}\"\n");
    let _ = writeln!(s, "_Static_assert(WRK_DATA_BASE == {DATA_BASE}, \"the address in cc.rs\");");
    if !variant.is_windows() {
        let (name, size) = (elf::HEADERS, elf::HEADER);
        let _ = writeln!(s, "const unsigned char {name}[{size} * 16] __attribute__((aligned(8))) = {{1}};");
    }
    let _ = writeln!(s, "const void *const {}[] = {{\n&wrk_missing,", elf::NAMES);
    for name in names {
        let _ = writeln!(s, "&{},", name.unwrap_or("wrk_missing"));
    }
    s + "};\n"
}
