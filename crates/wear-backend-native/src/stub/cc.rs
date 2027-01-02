//! Compiles `runtime/c/kilat.c`. Part of the build script and, for the variant that tests use, of the crate itself.

use super::elf;
use std::fmt::Write;
use std::path::Path;
use std::process::Command;

/// Where the code and the data of a program go: `WRK_CODE_BASE` and `WRK_DATA_BASE` in `kilat.h`.
pub const CODE_BASE: u32 = 0x1000_0000;
pub const DATA_BASE: u32 = 0x3000_0000;

/// See the top of `runtime/c/kilat.c`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[allow(dead_code)] // the build script makes two of them, the crate the third
pub enum Variant {
    /// On top of libc and libm.
    Full,
    /// On top of system calls.
    Core,
    /// Like `Full`, and finds mistakes in the counting of references.
    Checked,
}

/// A C compiler and the options that belong to it.
#[derive(Debug)]
pub struct Cc {
    words: Vec<String>,
    is_gcc: bool,
}

impl Cc {
    /// The first of `commands` that can make a program for x86-64 Linux. Each is a program and maybe some options.
    /// The program in `dir` that shows it stays there.
    pub fn find(commands: &[String], dir: &Path) -> Option<Cc> {
        let source = dir.join("probe.c");
        std::fs::write(&source, "#include <math.h>\n#include <stdio.h>\nint main(void) { return puts(\"\") < 0; }\n")
            .ok()?;
        commands.iter().find_map(|command| {
            let words: Vec<String> = command.split_whitespace().map(String::from).collect();
            let output = Command::new(words.first()?).args(&words[1..]).arg("--version").output().ok()?;
            let is_gcc = !String::from_utf8_lossy(&output.stdout).contains("clang");
            let cc = Cc { words, is_gcc };
            let program = dir.join("probe");
            cc.run(&["-no-pie", "-lm"], &source, &program).ok()?;
            let file = std::fs::read(program).ok()?;
            elf::is_x86_64(&file).then_some(cc)
        })
    }

    fn run(&self, options: &[&str], source: &Path, program: &Path) -> Result<(), String> {
        let mut command = Command::new(&self.words[0]);
        // Libraries count only behind the file that needs them.
        let (after, before): (Vec<&str>, Vec<&str>) = options.iter().partition(|o| o.starts_with("-l"));
        command.args(&self.words[1..]).args(before).arg(source).args(after).arg("-o").arg(program);
        let output = command.output().map_err(|e| format!("{}: {e}", self.words[0]))?;
        if output.status.success() {
            return Ok(());
        }
        Err(format!("{command:?}\n{}", String::from_utf8_lossy(&output.stderr).trim_end()))
    }

    /// The options for a variant of the runtime.
    pub fn options(&self, variant: Variant) -> Vec<&'static str> {
        // Like the C backend does for the same code; rounding must not depend on the backend.
        let mut options = vec!["-std=gnu11", "-w", "-fwrapv", "-fno-math-errno", "-ffp-contract=off", "-msse4.1"];
        options.extend(["-fno-pie", "-no-pie", "-fno-asynchronous-unwind-tables"]);
        // Some distributions switch these on. The code of the program has none of them either.
        options.extend([
            "-fno-stack-protector",
            "-fcf-protection=none",
            "-fno-stack-clash-protection",
            "-U_FORTIFY_SOURCE",
        ]);
        if self.is_gcc {
            options.extend(["-fno-ipa-bit-cp", "-fno-trapping-math"]); // see cc_flags in wear-cli
        }
        options.extend(match variant {
            Variant::Full => ["-O2"].as_slice(),
            Variant::Core => ["-O2", "-DWRK_CORE", "-static", "-nostdlib"].as_slice(),
            Variant::Checked => {
                const WRAP: &str = "-Wl,--wrap=malloc,--wrap=calloc,--wrap=realloc,--wrap=free";
                ["-O1", "-DWRK_CHECKED", "-DWR_DEBUG", "-DWR_LIBC_MALLOC", WRAP].as_slice()
            }
        });
        // Only what the names need.
        options.extend(["-ffunction-sections", "-fdata-sections", "-Wl,--gc-sections"]);
        options.extend(["-Wl,-u,wrk_names", "-Wl,-u,wrk_headers", "-Wl,--as-needed"]);
        // For a quick start: few segments, little work for the dynamic linker, and the small variables next to each
        // other instead of between big buffers, so that fewer pages are touched.
        options.extend(["-Wl,-z,noseparate-code", "-Wl,-z,norelro", "-Wl,-z,lazy", "-Wl,--hash-style=gnu"]);
        options.extend(["-Wl,--sort-section=alignment", "-Wl,--build-id=none"]);
        if variant != Variant::Core {
            options.extend(["-ldl", "-lm"]);
        }
        options
    }

    /// Writes the executable `program` with the runtime. See [`source`].
    pub fn compile(&self, variant: Variant, source: &Path, program: &Path) -> Result<(), String> {
        self.run(&self.options(variant), source, program)
    }
}

/// The C file to compile: the runtime in the folder `runtime`, a table of the addresses of `names`, and room for the
/// program headers. `None` stands for a name that this variant does not have.
pub fn source<'a>(runtime: &Path, names: impl Iterator<Item = Option<&'a str>>) -> String {
    let path = runtime.join("kilat.c").display().to_string().replace('\\', "/");
    let mut s = format!(
        "static const char wrk_missing = 1;\n\
         #include \"{path}\"\n\
         _Static_assert(WRK_CODE_BASE == {CODE_BASE} && WRK_DATA_BASE == {DATA_BASE}, \"the bases in cc.rs\");\n\
         const unsigned char {}[{} * 16] __attribute__((aligned(8))) = {{1}};\n\
         const void *const {}[] = {{\n&wrk_missing,\n",
        elf::HEADERS,
        elf::HEADER,
        elf::NAMES,
    );
    for name in names {
        let _ = writeln!(s, "&{},", name.unwrap_or("wrk_missing"));
    }
    s + "};\n"
}
