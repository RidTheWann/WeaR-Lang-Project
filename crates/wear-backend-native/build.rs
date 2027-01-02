//! Compiles the runtime of Kilat into executables with room for a program (see `src/stub.rs`) and writes
//! `$OUT_DIR/stub.rs`, which puts them and the addresses of their functions into the crate.
//!
//! The ones for Linux are made when the compiler itself is for x86-64 Linux, because they need its headers and
//! libraries. The ones for Windows need nothing but a C compiler that can make ELF files, so every compiler has them if
//! there is one: gcc or clang on Linux, clang with lld elsewhere. Without them it makes programs with the C backend
//! only, so nothing that is missing here is an error, but there is a warning.

// The crate itself uses more of these.
#[allow(dead_code)]
#[path = "src/stub/cc.rs"]
mod cc;
#[allow(dead_code)]
#[path = "src/stub/elf.rs"]
mod elf;
#[allow(dead_code)]
#[path = "src/stub/pe.rs"]
mod pe;

use cc::{Cc, Variant};
use std::env;
use std::fmt::Write;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::exit;
use std::thread::ScopedJoinHandle;

/// Modules of the library whose native code is only in the variants with everything.
const ONLY_FULL: [&str; 2] = ["game", "http"];

fn main() {
    let out = PathBuf::from(env::var_os("OUT_DIR").expect("cargo sets OUT_DIR"));
    let text = stubs(&out).unwrap_or_else(|message| {
        eprintln!("{message}");
        exit(1)
    });
    fs::write(out.join("stub.rs"), text).expect("OUT_DIR is writable");
}

/// What the variants have in common.
struct Runtime {
    folder: PathBuf,
    /// The names in `rt.rs`.
    names: Vec<String>,
    /// Functions that the library declares, and their modules.
    externals: Vec<(String, String)>,
    out: PathBuf,
}

/// The Rust code with everything that can be made here.
fn stubs(out: &Path) -> Result<String, String> {
    println!("cargo:rerun-if-changed=build.rs");
    let here = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").ok_or("no CARGO_MANIFEST_DIR")?);
    let (folder, library) = (here.join("../../runtime/c"), here.join("../../std"));
    for path in [&here.join("src/rt.rs"), &here.join("src/stub"), &library] {
        println!("cargo:rerun-if-changed={}", path.display());
    }
    for dir in [&folder, &folder.join("windows")] {
        for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
            if entry.path().extension().is_some_and(|e| e == "c" || e == "h") {
                println!("cargo:rerun-if-changed={}", entry.path().display());
            }
        }
    }
    let mut externals = vec![];
    library_names(&library, &mut externals)?;
    externals.sort();
    let names = runtime_names(&read(&here.join("src/rt.rs"))?)?;
    let runtime = Runtime { folder, names, externals, out: out.to_path_buf() };

    let (target, system) = (var("TARGET"), var("CARGO_CFG_TARGET_OS"));
    let commands = commands(&target);
    let for_linux = target.starts_with("x86_64-") && system == "linux";
    let linux = if for_linux { Cc::find(&commands, false, out) } else { None };
    let windows = Cc::find(&commands, true, out);
    if for_linux && linux.is_none() {
        println!("cargo:warning=no C compiler for x86-64 Linux: the built-in code generator will not be available");
    }
    if system == "windows" && windows.is_none() {
        println!("cargo:warning=no clang with lld: the built-in code generator will not be available");
        println!("cargo:warning=winget install LLVM.LLVM installs both");
    }
    let (linux, windows) = std::thread::scope(|threads| {
        let windows = windows.as_ref().map(|cc| {
            threads.spawn(|| runtime.stub(cc, "Windows", Variant::WindowsFull, Variant::Windows))
        });
        let linux = linux.as_ref().map(|cc| runtime.stub(cc, "Linux", Variant::Full, Variant::Core));
        (linux, windows.map(joined))
    });

    let mut s = String::new();
    let externals: Vec<&str> = runtime.externals.iter().map(|(name, _)| name.as_str()).collect();
    let _ = writeln!(s, "#[allow(dead_code)]\nstatic EXTERNALS: &[&str] = &{externals:?};");
    for (system, stub) in [("Linux", linux), ("Windows", windows)] {
        let stub = stub.unwrap_or(Ok("None".into())).unwrap_or_else(|message| {
            println!("cargo:warning=programs for {system} need a C compiler, because the runtime does not compile:");
            message.lines().take(20).for_each(|line| println!("cargo:warning={line}"));
            "None".into()
        });
        let _ = writeln!(s, "static {}: Option<Stub> = {stub};", system.to_uppercase());
    }
    Ok(s)
}

/// The result of a thread.
fn joined<T>(thread: ScopedJoinHandle<Result<T, String>>) -> Result<T, String> {
    thread.join().unwrap_or_else(|_| Err("a thread panicked".into()))
}

fn var(name: &str) -> String {
    println!("cargo:rerun-if-env-changed={name}");
    env::var(name).unwrap_or_default()
}

/// Programs that may be able to compile for x86-64 Linux, with their options. The best ones come first.
fn commands(target: &str) -> Vec<Vec<String>> {
    let words = |text: &str| text.split_whitespace().map(String::from).collect::<Vec<_>>();
    let mut commands = vec![words(&var("CC_x86_64-unknown-linux-gnu")), words(&var("CC_x86_64_unknown_linux_gnu"))];
    if target.starts_with("x86_64-") && target.contains("-linux-") {
        let own = [format!("CC_{target}"), format!("CC_{}", target.replace('-', "_"))];
        commands.extend(own.iter().map(String::as_str).chain(["TARGET_CC", "CC"]).map(|name| words(&var(name))));
    }
    let host = var("HOST");
    if host.starts_with("x86_64-") && host.contains("-linux-") {
        commands.extend(["cc", "clang", "gcc"].map(words));
    } else {
        commands.extend(["x86_64-linux-gnu-gcc", "x86_64-linux-musl-gcc"].map(words));
        let mut programs = vec![PathBuf::from("clang")];
        programs.extend(["ProgramW6432", "ProgramFiles"].map(|dir| Path::new(&var(dir)).join("LLVM/bin/clang.exe")));
        programs.extend(["/opt/homebrew/opt/llvm/bin/clang", "/usr/local/opt/llvm/bin/clang"].map(PathBuf::from));
        let options = words("--target=x86_64-unknown-linux-gnu -fuse-ld=lld");
        commands.extend(programs.iter().map(|p| [&[p.display().to_string()], &options[..]].concat()));
    }
    commands
}

impl Runtime {
    /// Compiles two variants at the same time and returns the Rust code for the `Stub`.
    fn stub(&self, cc: &Cc, system: &str, full: Variant, core: Variant) -> Result<String, String> {
        let (full, core) = std::thread::scope(|threads| {
            let core = threads.spawn(|| self.image(cc, core));
            (self.image(cc, full), joined(core))
        });
        let images = format!("full: {}, core: Some({})", full?, core?);
        Ok(format!("Some(Stub {{ system: System::{system}, externals: EXTERNALS, {images} }})"))
    }

    /// Compiles a variant and returns the Rust code for its `Image`.
    fn image(&self, cc: &Cc, variant: Variant) -> Result<String, String> {
        let (name, full) = match variant {
            Variant::Full | Variant::Checked => ("linux-full", true),
            Variant::Core => ("linux-core", false),
            Variant::Windows => ("windows-core", false),
            Variant::WindowsFull => ("windows-full", true),
        };
        let known = self.names.iter().map(|n| Some(n.as_str()));
        let has = |module: &str| full || !ONLY_FULL.contains(&module);
        let all = known.chain(self.externals.iter().map(|(n, module)| has(module).then_some(n.as_str())));
        let (source, program) = (self.out.join(format!("{name}.c")), self.out.join(name));
        fs::write(&source, cc::source(variant, &self.folder, all)).map_err(|e| e.to_string())?;
        cc.compile(variant, &self.folder, &source, &program)?;
        let file = fs::read(&program).map_err(|e| e.to_string())?;
        let image = match variant {
            Variant::Windows | Variant::WindowsFull => pe::cut(&file, cc::DATA_BASE),
            _ => elf::cut(file, cc::DATA_BASE),
        };
        let image = image.map_err(|e| format!("{}: {e}", program.display()))?;
        for (extension, bytes) in [("image", &image.file), ("symbols", &image.symbols), ("names", &image.names)] {
            fs::write(program.with_extension(extension), bytes).map_err(|e| e.to_string())?;
        }
        let borrowed = |text: String| format!("std::borrow::Cow::Borrowed({text})");
        let file = |extension| borrowed(format!("include_bytes!({:?})", program.with_extension(extension)));
        let parts = [
            format!("file: {}", file("image")),
            format!("headers: {}", image.headers),
            format!("addresses: {}", borrowed(format!("&{:?}", image.addresses))),
            format!("symbols: {}", file("symbols")),
            format!("names: {}", file("names")),
            format!("loader: {}", borrowed(format!("{:?}", image.loader))),
            format!("glibc: {:?}", image.glibc),
        ];
        Ok(format!("Image {{ {} }}", parts.join(", ")))
    }
}

/// A text, whatever ends its lines.
fn read(path: &Path) -> Result<String, String> {
    let text = fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(text.replace("\r\n", "\n"))
}

/// The names in `names! { ... }`.
fn runtime_names(source: &str) -> Result<Vec<String>, String> {
    let list = source.split_once("\nnames! {\n").and_then(|(_, rest)| rest.split_once("\n}\n"));
    let (list, _) = list.ok_or("rt.rs has no list of names")?;
    let code = list.lines().map(|line| line.split("//").next().unwrap_or(""));
    Ok(code.flat_map(str::split_whitespace).map(String::from).collect())
}

/// The C functions that the library declares with `extern c def f() = "name"` or `c "name"`, and their modules.
fn library_names(dir: &Path, found: &mut Vec<(String, String)>) -> Result<(), String> {
    for entry in fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))? {
        let path = entry.map_err(|e| e.to_string())?.path();
        if path.is_dir() {
            library_names(&path, found)?;
        } else if path.extension().is_some_and(|e| e == "wr") {
            let module = path.file_stem().unwrap_or_default().to_string_lossy();
            for line in read(&path)?.lines().map(str::trim) {
                let text = match line.strip_prefix("extern c ") {
                    Some(declaration) => declaration.split_once("= \"").map(|(_, text)| text),
                    None => line.strip_prefix("c \""),
                };
                if let Some((name, _)) = text.and_then(|t| t.split_once('"')) {
                    found.push((name.to_string(), module.to_string()));
                }
            }
        }
    }
    Ok(())
}
