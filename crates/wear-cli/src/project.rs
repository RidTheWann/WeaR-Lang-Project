//! Project entry points, `wear new` and `wear targets`.

use crate::args::{Mode, Opts};
use crate::build::{self, Kind};
use crate::front::{EXIT_COMPILE_ERROR, EXIT_USAGE};
use crate::ui::{self, tr};
use crate::{kilat, packages, toolchain};
use std::path::{Path, PathBuf};
use wear_syntax::diag::Lang;

/// A directory names its main program, including when the file is missing.
pub fn entry_path(name: &str) -> PathBuf {
    let path = PathBuf::from(name);
    if path.is_dir() { path.join("main.wr") } else { path }
}

/// Commands taking one program default to main.wr in the current directory.
pub fn main_file(opts: &Opts, command: &str) -> Result<PathBuf, i32> {
    let message = match opts.files.as_slice() {
        [name] => return Ok(entry_path(name)),
        [] if Path::new("main.wr").is_file() => return Ok(PathBuf::from("main.wr")),
        [] => tr!(
            "which file? No main.wr here.\nusage: wear {command} <file.wr>",
            "berkas yang mana? Tidak ada main.wr di sini.\npemakaian: wear {command} <berkas.wr>"
        ),
        [_, extra, ..] => tr!("unexpected argument '{extra}'", "argumen '{extra}' tidak diharapkan"),
    };
    ui::error(&message);
    Err(EXIT_USAGE)
}

const MAIN_EN: &str = r#"# {project}: run with `wear run`

def greet(name: str) -> str:
    return f"Hello, {name}!"

# Another program can use this file as the package `{package}`; what follows runs only here.
if __name__ == "__main__":
    print(greet("world"))
    for i in range(1, 4):
        print(f"{i} squared is {i * i}")
"#;

const MAIN_ID: &str = r#"# {project}: jalankan dengan `wear run`

fungsi sapa(nama: teks) -> teks:
    kembalikan f"Halo, {nama}!"

# Program lain bisa memakai berkas ini sebagai paket `{package}`; yang di bawah hanya berjalan di sini.
jika __name__ == "__main__":
    cetak(sapa("dunia"))
    untuk i dalam rentang(1, 4):
        cetak(f"{i} kuadrat adalah {i * i}")
"#;

const README_EN: &str = "# {project}

A program written in WeaR.

```
wear check                    # check main.wr and its imports
wear run                      # compile and run
wear watch                    # run again after every change
wear build                    # native program
wear build --release          # optimise with a C compiler
wear build --target web       # one HTML file
wear fmt main.wr              # tidy up the source
wear add owner/repo           # use a package from GitHub
```
";

const README_ID: &str = "# {project}

Program yang ditulis dengan WeaR.

```
wear check                    # periksa main.wr dan modul yang diimpor
wear run                      # kompilasi dan jalankan
wear watch                    # jalankan lagi setiap ada perubahan
wear build                    # program native
wear build --release          # optimalkan dengan kompiler C
wear build --target web       # satu berkas HTML
wear fmt main.wr              # rapikan kode
wear add pemilik/repo         # pakai paket dari GitHub
```
";

const GITIGNORE: &str = "/build/\n/wear_modules/\n*.exe\n*.o\n*.wasm\n";

pub fn new(opts: &Opts) -> Result<i32, i32> {
    let [target] = opts.files.as_slice() else {
        ui::error(&tr!("usage: wear new <name>", "pemakaian: wear new <nama>"));
        return Err(EXIT_USAGE);
    };
    let dir = Path::new(target);
    let name = dir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    if name.is_empty() {
        ui::error(&tr!("'{target}' is not a usable project name", "'{target}' tidak bisa dipakai sebagai nama proyek"));
        return Err(EXIT_USAGE);
    }
    let fail = |path: &Path, e: std::io::Error| {
        let path = path.display();
        ui::error(&tr!("cannot create {path}: {e}", "tidak bisa membuat {path}: {e}"));
        EXIT_COMPILE_ERROR
    };
    let is_empty = std::fs::read_dir(dir).map(|mut entries| entries.next().is_none());
    if dir.exists() && !is_empty.unwrap_or(false) {
        ui::error(&tr!("{target} already exists and is not empty", "{target} sudah ada dan tidak kosong"));
        return Err(EXIT_COMPILE_ERROR);
    }
    std::fs::create_dir_all(dir).map_err(|e| fail(dir, e))?;
    let (main, readme) = match ui::lang() {
        Lang::En => (MAIN_EN, README_EN),
        Lang::Id => (MAIN_ID, README_ID),
    };
    let package = packages::name_for(&name);
    let manifest = packages::new_manifest(&package);
    for (file, text) in [("main.wr", main), ("wear.toml", &manifest), ("README.md", readme), (".gitignore", GITIGNORE)] {
        let path = dir.join(file);
        let text = text.replace("{project}", &name).replace("{package}", &package);
        std::fs::write(&path, text).map_err(|e| fail(&path, e))?;
    }
    ui::outln(&tr!("Created {target}. Next: cd {target} && wear run", "{target} dibuat. Lanjut: cd {target} && wear run"));
    Ok(0)
}

/// Shows which targets work on this machine and what is missing for the others.
pub fn targets(opts: &Opts) -> Result<i32, i32> {
    let requested = opts.cc.as_deref();
    let compiler = |cc: toolchain::Cc| {
        let mut args: Vec<&str> = cc.prefix.iter().filter(|p| *p == "cc").map(String::as_str).collect();
        args.push("--version");
        let version = toolchain::version_line(&cc.program, &args).unwrap_or_default();
        format!("{} ({version})", cc.program.display())
    };
    let missing = |what: String| Err(what);
    // What the built-in code generator can do, and what a C compiler adds to it.
    let native = |kind: Kind, cc: Option<toolchain::Cc>, needed: &str| {
        match (kilat::wanted(&kind, Mode::Quick, opts), cc.map(compiler)) {
            (true, Some(cc)) => Ok(tr!("built in; with --release: {cc}", "bawaan; dengan --release: {cc}")),
            (true, None) => Ok(tr!("built in; --release needs {needed}", "bawaan; --release membutuhkan {needed}")),
            (false, Some(cc)) => Ok(cc),
            (false, None) => missing(tr!("needs {needed}", "membutuhkan {needed}")),
        }
    };
    let mut rows: Vec<(String, Result<String, String>)> = vec![];
    rows.push(("native".into(), native(Kind::Native, toolchain::native_cc(requested), "clang / gcc / zig")));
    let engine = toolchain::js_engine().map(|e| {
        let version = toolchain::version_line(&e.program, &["--version"]).unwrap_or_default();
        format!("{} ({} {version})", e.program.display(), e.name)
    });
    rows.push((
        "js".into(),
        Ok(engine.clone().unwrap_or_else(|| {
            tr!("can be built; running needs Node.js, Bun or Deno", "bisa dibangun; menjalankan butuh Node.js, Bun atau Deno")
        })),
    ));
    rows.push(("web".into(), Ok(tr!("built in", "bawaan"))));
    rows.push((
        "wasm".into(),
        toolchain::wasm_cc(None)
            .map(compiler)
            .map_or_else(|| missing(tr!("needs clang and lld", "membutuhkan clang dan lld")), Ok),
    ));
    rows.push(("c".into(), Ok(tr!("built in", "bawaan"))));
    for (name, ..) in toolchain::SYSTEMS {
        let needed = if *name == "windows" { "zig / mingw-w64" } else { "zig" };
        rows.push((name.to_string(), native(Kind::System(name.to_string()), toolchain::system_cc(name, None), needed)));
    }
    for (name, state) in rows {
        let (mark, text) = match state {
            Ok(text) => (tr!("yes", "ya"), text),
            Err(text) => (tr!("no", "tidak"), text),
        };
        ui::outln(&format!("{name:<12} {mark:<6} {text}"));
    }
    if toolchain::wasm_cc(None).is_some() && build::wasm_linker().is_none() {
        ui::note(&tr!("wasm-ld was not found; install lld", "wasm-ld tidak ditemukan; pasang lld"));
    }
    Ok(0)
}
