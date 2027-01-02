//! Compiles the runtime of Kilat into executables with room for a program (see `src/stub.rs`) and writes
//! `$OUT_DIR/stub.rs`, which puts them and the addresses of their functions into the crate.
//!
//! On other systems, or without a C compiler, the crate is built without a runtime. Then the compiler makes
//! programs with the C backend only.

// The crate itself uses more of these two.
#[allow(dead_code)]
#[path = "src/stub/cc.rs"]
mod cc;
#[allow(dead_code)]
#[path = "src/stub/elf.rs"]
mod elf;

use cc::{Cc, Variant};
use std::env;
use std::fmt::Write;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::exit;

/// Modules of the library whose native code needs libc.
const WITH_LIBC: [&str; 2] = ["game", "http"];

fn main() {
    let out = PathBuf::from(env::var_os("OUT_DIR").expect("cargo sets OUT_DIR"));
    let text = match compiler(&out) {
        None => "pub static STUB: Option<Stub> = None;\n".to_string(),
        Some(cc) => stubs(&cc, &out).unwrap_or_else(|message| {
            eprintln!("the runtime of the built-in code generator does not compile:\n{message}");
            exit(1)
        }),
    };
    fs::write(out.join("stub.rs"), text).expect("OUT_DIR is writable");
}

fn compiler(out: &Path) -> Option<Cc> {
    println!("cargo:rerun-if-changed=build.rs");
    let var = |name: &str| env::var(name).unwrap_or_default();
    let target = var("TARGET");
    if !target.starts_with("x86_64-") || var("CARGO_CFG_TARGET_OS") != "linux" {
        return None;
    }
    let mut commands = vec![];
    for name in [format!("CC_{target}"), format!("CC_{}", target.replace('-', "_")), "TARGET_CC".into(), "CC".into()] {
        println!("cargo:rerun-if-env-changed={name}");
        commands.push(var(&name));
    }
    let host = var("HOST");
    let usual: &[&str] = match host.starts_with("x86_64-") && host.contains("-linux-") {
        true => &["cc", "clang", "gcc"],
        false => &["x86_64-linux-gnu-gcc", "x86_64-linux-musl-gcc"],
    };
    commands.extend(usual.iter().map(|c| c.to_string()));
    let cc = Cc::find(&commands, out);
    if cc.is_none() {
        println!("cargo:warning=no C compiler for x86-64 Linux: the built-in code generator will not be available");
    }
    cc
}

/// Compiles both variants and returns the Rust code with them.
fn stubs(cc: &Cc, out: &Path) -> Result<String, String> {
    let here = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").ok_or("no CARGO_MANIFEST_DIR")?);
    let (runtime, library) = (here.join("../../runtime/c"), here.join("../../std"));
    for path in [&here.join("src/rt.rs"), &here.join("src/stub"), &library] {
        println!("cargo:rerun-if-changed={}", path.display());
    }
    for entry in fs::read_dir(&runtime).map_err(|e| format!("{}: {e}", runtime.display()))? {
        let path = entry.map_err(|e| e.to_string())?.path();
        if path.extension().is_some_and(|e| e == "c" || e == "h") {
            println!("cargo:rerun-if-changed={}", path.display());
        }
    }
    let names = runtime_names(&read(&here.join("src/rt.rs"))?)?;
    let mut externals = vec![];
    library_names(&library, &mut externals)?;
    externals.sort();

    let image = |variant, name: &str| {
        let lacks = |module: &String| variant == Variant::Core && WITH_LIBC.contains(&module.as_str());
        let known = names.iter().map(|n| Some(n.as_str()));
        let all = known.chain(externals.iter().map(|(n, module)| (!lacks(module)).then_some(n.as_str())));
        let (source, program) = (out.join(format!("{name}.c")), out.join(name));
        fs::write(&source, cc::source(&runtime, all)).map_err(|e| e.to_string())?;
        cc.compile(variant, &source, &program)?;
        let file = fs::read(&program).map_err(|e| e.to_string())?;
        let image = elf::cut(file, cc::CODE_BASE as u64).map_err(|e| format!("{}: {e}", program.display()))?;
        for (extension, bytes) in [("image", &image.file), ("symbols", &image.symbols), ("names", &image.names)] {
            fs::write(program.with_extension(extension), bytes).map_err(|e| e.to_string())?;
        }
        let file = |extension| format!("Cow::Borrowed(include_bytes!({:?}))", program.with_extension(extension));
        Ok::<_, String>(format!(
            "Image {{ file: {}, headers: {}, addresses: Cow::Borrowed(&{:?}), symbols: {}, names: {}, \
             loader: Cow::Borrowed({:?}), glibc: {:?} }}",
            file("image"),
            image.headers,
            image.addresses,
            file("symbols"),
            file("names"),
            image.loader,
            image.glibc,
        ))
    };
    let (full, core) = std::thread::scope(|threads| {
        let full = threads.spawn(|| image(Variant::Full, "full"));
        let core = image(Variant::Core, "core");
        (full.join().unwrap_or_else(|_| Err("the thread panicked".into())), core)
    });
    let mut s = String::new();
    let externals: Vec<&str> = externals.iter().map(|(name, _)| name.as_str()).collect();
    let _ = writeln!(s, "static EXTERNALS: &[&str] = &{externals:?};");
    let _ = writeln!(s, "pub static STUB: Option<Stub> =");
    let _ = writeln!(s, "    Some(Stub {{ externals: EXTERNALS, full: {}, core: Some({}) }});", full?, core?);
    Ok(s)
}

fn read(path: &Path) -> Result<String, String> {
    fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))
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
