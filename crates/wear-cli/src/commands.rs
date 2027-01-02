//! Commands that turn files into files: build, check, fmt, translate, emit.

use crate::args::{Mode, Opts};
use crate::build::{self, Kind};
use crate::front::{self, DiskLoader, EXIT_COMPILE_ERROR, EXIT_USAGE};
use crate::json::Json;
use crate::support::Os;
use crate::ui::{self, tr};
use crate::{clock, kilat, packages, wasm, web};
use std::path::{Path, PathBuf};
use wear_backend_c::CTarget;
use wear_syntax::diag::Diag;
use wear_syntax::source::SourceMap;

fn usage(text: String) -> i32 {
    ui::error(&text);
    EXIT_USAGE
}

fn one_file<'a>(opts: &'a Opts, command: &str) -> Result<&'a str, i32> {
    match opts.files.as_slice() {
        [file] => Ok(file),
        [] => Err(usage(tr!("usage: wear {command} <file.wr>", "pemakaian: wear {command} <berkas.wr>"))),
        [_, extra, ..] => Err(usage(tr!("unexpected argument '{extra}'", "argumen '{extra}' tidak diharapkan"))),
    }
}

// -------------------------------------------------------------------- build

pub fn build(opts: &Opts) -> Result<i32, i32> {
    let file = one_file(opts, "build")?;
    let kind = Kind::parse(opts.target.as_deref()).map_err(usage)?;
    let path = Path::new(file);
    let out = output_path(path, &kind, opts)?;
    // Without an option: as fast as possible where that works, otherwise as fast a program as possible.
    let quick = opts.mode.is_none() && kilat::wanted(&kind, Mode::Quick, opts);
    let mode = opts.mode.unwrap_or(Mode::Release);
    let unit = front::compile_file(path, kind.sema_target(opts), opts.dialect.as_deref())?;
    clock::step("check");
    let program = unit.program()?;
    let mut made = vec![out.clone()];
    let mut hint = None;
    let code = quick.then(|| kilat::build(program, &unit.map)).flatten();
    match &kind {
        Kind::Native if code.is_some() => build::write_program(&out, &code.unwrap_or_default())?,
        Kind::Native | Kind::System(_) => {
            let cc = build::need_cc(&kind, opts)?;
            let output = build::emit_c(program, &unit.map, CTarget::Native, mode, opts.lib)?;
            let (before, mut after) = build::cc_flags(&cc, mode, opts, &program.std_modules);
            if opts.lib && cc.os == Os::Macos {
                // What programs that are linked with it will look for; otherwise the path of the output.
                let name = out.file_name().unwrap_or_default().to_string_lossy();
                after.push(format!("-Wl,-install_name,@rpath/{name}"));
            }
            build::compile_c(&cc, &output.source, &before, &after, &out, opts)?;
            made.extend(write_header(&out, output.header)?);
        }
        Kind::C => {
            let output = build::emit_portable_c(program, &unit.map, mode, opts.lib)?;
            let command = c_command(&out, opts, &program.std_modules);
            build::write_file(&out, format!("/* {command} */\n{}", output.source).as_bytes())?;
            made.extend(write_header(&out, output.header)?);
            hint = Some(tr!("compile it with: {command}", "kompilasi dengan: {command}"));
        }
        Kind::Js => {
            let output = build::emit_js(program, &unit.map, opts.lib);
            build::write_file(&out, output.code.as_bytes())?;
            if opts.lib {
                made.extend(write_dts(&out, output.dts)?);
            }
        }
        Kind::Wasm => {
            let cc = build::need_cc(&kind, opts)?;
            let output = build::emit_c(program, &unit.map, CTarget::Wasm, mode, opts.lib)?;
            let binary = out.with_extension("wasm");
            build::compile_c(&cc, &output.source, &build::wasm_flags(mode, opts), &[], &binary, opts)?;
            let name = binary.file_name().unwrap_or_default().to_string_lossy().into_owned();
            let loader = wasm::module(output.js_glue.as_deref(), &wasm::Source::Neighbour(name), program, opts.lib);
            build::write_file(&out, loader.as_bytes())?;
            made.push(binary);
            if opts.lib {
                // The declarations depend only on the types of the exported functions.
                made.extend(write_dts(&out, build::emit_js(program, &unit.map, true).dts)?);
            }
        }
        Kind::Web => {
            let html = web::page(&unit, mode, opts)?;
            build::write_file(&out, html.as_bytes())?;
        }
    }
    clock::step("write");
    if !opts.quiet {
        for path in made {
            let size = path.metadata().map(|m| m.len()).unwrap_or(0);
            ui::outln(&format!("{} ({})", path.display(), human_size(size)));
        }
        hint.iter().for_each(|text| ui::note(text));
    }
    Ok(0)
}

/// How to make a program or a library from the C file of `--target c` on a system like this one.
fn c_command(file: &Path, opts: &Opts, modules: &[String]) -> String {
    let name = |p: &Path| p.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let mut words = vec!["cc".to_string(), "-O2".into()];
    if opts.lib {
        let lib = default_name(&file.file_stem().unwrap_or_default().to_string_lossy(), &Kind::Native, Os::host(), true);
        words.extend(["-shared".into(), "-fPIC".into(), "-o".into(), lib]);
    }
    words.extend([name(file), "-lm".into()]);
    words.extend(opts.libs.iter().map(|l| format!("-l{l}")));
    words.extend(crate::support::link_args(modules, Os::host()));
    let mut seen = std::collections::HashSet::new();
    words.retain(|w| seen.insert(w.clone()));
    words.join(" ")
}

/// TypeScript looks for `x.d.mts` beside `x.mjs`, and for `x.d.ts` beside `x.js`.
fn write_dts(out: &Path, dts: Option<String>) -> Result<Option<PathBuf>, i32> {
    let Some(dts) = dts else { return Ok(None) };
    let path = out.with_extension(if out.extension().is_some_and(|e| e == "mjs") { "d.mts" } else { "d.ts" });
    build::write_file(&path, dts.as_bytes())?;
    Ok(Some(path))
}

fn write_header(out: &Path, header: Option<String>) -> Result<Option<PathBuf>, i32> {
    let Some(header) = header else { return Ok(None) };
    // `libgame.so` belongs to `game.h`.
    let path = out.with_extension("h");
    let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let path = if out.extension().is_some_and(|e| e != "c") { path.with_file_name(name.strip_prefix("lib").unwrap_or(&name)) } else { path };
    build::write_file(&path, header.as_bytes())?;
    Ok(Some(path))
}

pub fn human_size(bytes: u64) -> String {
    match bytes {
        0..=9999 => format!("{bytes} B"),
        10_000..=9_999_999 => format!("{:.1} kB", bytes as f64 / 1e3),
        _ => format!("{:.1} MB", bytes as f64 / 1e6),
    }
}

/// `-o`, or the name of the source file with the extension of the target, in the current directory.
fn output_path(source: &Path, kind: &Kind, opts: &Opts) -> Result<PathBuf, i32> {
    let os = match kind {
        Kind::System(name) => crate::toolchain::SYSTEMS.iter().find(|s| s.0 == name).map_or(Os::host(), |s| s.1),
        _ => Os::host(),
    };
    let stem = source.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let default = default_name(&stem, kind, os, opts.lib);
    let mut out = opts.out.as_ref().map_or_else(|| PathBuf::from(&default), PathBuf::from);
    if out.is_dir() {
        if opts.out.is_none() {
            let shown = out.display();
            return Err(usage(tr!(
                "{shown} is a directory; choose another name with -o",
                "{shown} adalah direktori; pilih nama lain dengan -o"
            )));
        }
        out = out.join(&default);
    }
    // The loader and the module have the same name with different extensions.
    if *kind == Kind::Wasm && out.extension().is_none_or(|e| e == "wasm") {
        out.set_extension("mjs");
    }
    if out.canonicalize().is_ok_and(|o| source.canonicalize().is_ok_and(|s| s == o)) {
        return Err(usage(tr!("the output would overwrite the source file", "hasil akan menimpa berkas sumber")));
    }
    if let Some(parent) = out.parent().filter(|p| !p.as_os_str().is_empty() && !p.is_dir()) {
        let shown = parent.display();
        return Err(usage(tr!("directory {shown} does not exist", "direktori {shown} tidak ada")));
    }
    Ok(out)
}

fn default_name(stem: &str, kind: &Kind, os: Os, lib: bool) -> String {
    match (kind, os) {
        (Kind::Native | Kind::System(_), Os::Windows) => format!("{stem}{}", if lib { ".dll" } else { ".exe" }),
        (Kind::Native | Kind::System(_), Os::Macos) if lib => format!("lib{stem}.dylib"),
        (Kind::Native | Kind::System(_), Os::Linux) if lib => format!("lib{stem}.so"),
        (Kind::Native | Kind::System(_), _) => stem.to_string(),
        (Kind::C, _) => format!("{stem}.c"),
        (Kind::Js | Kind::Wasm, _) => format!("{stem}.mjs"),
        (Kind::Web, _) => format!("{stem}.html"),
    }
}

// -------------------------------------------------------------------- check

pub fn check(opts: &Opts) -> Result<i32, i32> {
    if opts.files.is_empty() {
        return Err(usage(tr!("usage: wear check <file.wr>...", "pemakaian: wear check <berkas.wr>...")));
    }
    let target = match opts.target.as_deref() {
        // Test targets of `wear selftest` differ only in flags.
        Some("native-debug") => wear_sema::Target::Native,
        name => Kind::parse(name).map_err(usage)?.sema_target(opts),
    };
    let mut ok = true;
    let mut all = vec![];
    for file in &opts.files {
        let path = Path::new(file);
        let (map, diags) = match front::read_source(path) {
            Ok(text) => {
                front::note_language(&text);
                let unit = front::analyse(path, text, target, opts.dialect.as_deref(), DiskLoader::default());
                (unit.map, unit.diags)
            }
            Err(message) => {
                ok = false;
                if opts.json {
                    let position = [("file", Json::str(file.as_str())), ("line", Json::num(1)), ("col", Json::num(1))];
                    let mut pairs = vec![("severity", Json::str("error"))];
                    pairs.extend(position);
                    pairs.extend([("message", Json::str(message.clone())), ("en", Json::str(message.clone())), ("id", Json::str(message))]);
                    all.push(Json::Obj(pairs.into_iter().map(|(k, v)| (k.to_string(), v)).collect()));
                } else {
                    ui::error(&message);
                }
                continue;
            }
        };
        ok &= !diags.iter().any(Diag::is_error);
        if opts.json {
            all.extend(diags.iter().map(|d| front::diag_to_json(&map, d)));
        } else {
            ui::err(&front::render_all(&map, &diags, ui::stderr_color()));
        }
    }
    if opts.json {
        ui::outln(&Json::obj([("ok", Json::Bool(ok)), ("diagnostics", Json::Arr(all))]).to_string());
    } else if ok && !opts.quiet {
        ui::outln(&tr!("no errors", "tidak ada galat"));
    }
    if ok { Ok(0) } else { Err(EXIT_COMPILE_ERROR) }
}

// ---------------------------------------------------------- fmt, translate

/// `.wr` files named directly or found below named directories.
fn source_files(names: &[String]) -> Vec<PathBuf> {
    fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
        let Ok(entries) = std::fs::read_dir(dir) else { return };
        let mut paths: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
        paths.sort();
        for path in paths {
            let hidden = path.file_name().is_some_and(|n| n.to_string_lossy().starts_with('.'));
            // Installed packages belong to others.
            if path.is_symlink() || hidden || path.file_name().is_some_and(|n| n == packages::manifest::MODULES) {
                continue;
            }
            if path.is_dir() {
                walk(&path, out);
            } else if path.extension().is_some_and(|e| e == "wr") {
                out.push(path);
            }
        }
    }
    let mut out = vec![];
    for name in names {
        let path = PathBuf::from(name);
        if path.is_dir() { walk(&path, &mut out) } else { out.push(path) }
    }
    out
}

pub fn fmt(opts: &Opts) -> Result<i32, i32> {
    if opts.files.is_empty() {
        return Err(usage(tr!("usage: wear fmt [--check] <files...>", "pemakaian: wear fmt [--check] <berkas...>")));
    }
    let (mut failed, mut changed) = (false, false);
    for path in source_files(&opts.files) {
        let text = match front::read_source(&path) {
            Ok(text) => text,
            Err(message) => {
                ui::error(&message);
                failed = true;
                continue;
            }
        };
        front::note_language(&text);
        let shown = path.display();
        match wear_syntax::fmt::format(&text, &front::parse_options(opts.dialect.as_deref())) {
            Ok(new) if new == text => {}
            Ok(new) => {
                changed = true;
                if opts.check {
                    ui::outln(&tr!("{shown} is not formatted", "{shown} belum rapi"));
                } else {
                    build::write_file(&path, new.as_bytes())?;
                    if !opts.quiet {
                        ui::outln(&tr!("formatted {shown}", "{shown} dirapikan"));
                    }
                }
            }
            Err(diags) => {
                failed = true;
                let mut map = SourceMap::new();
                map.add(path.to_string_lossy(), text);
                ui::err(&front::render_all(&map, &diags, ui::stderr_color()));
            }
        }
    }
    if failed || (opts.check && changed) { Err(EXIT_COMPILE_ERROR) } else { Ok(0) }
}

pub fn translate(opts: &Opts) -> Result<i32, i32> {
    let file = one_file(opts, "translate --to id")?;
    let known = wear_syntax::dialect::codes();
    let Some(to) = &opts.to else {
        return Err(usage(tr!("which language? --to {known}", "ke bahasa apa? --to {known}")));
    };
    let Some(dialect) = wear_syntax::dialect::find(to) else {
        return Err(usage(tr!("unknown language '{to}'; known: {known}", "bahasa '{to}' tidak dikenal; yang ada: {known}")));
    };
    let path = Path::new(file);
    let text = front::read_source(path).map_err(|message| {
        ui::error(&message);
        EXIT_COMPILE_ERROR
    })?;
    front::note_language(&text);
    let new = wear_syntax::translate::translate(&text, opts.dialect.as_deref(), &dialect.code).map_err(|diags| {
        let mut map = SourceMap::new();
        map.add(file, text.as_str());
        ui::err(&front::render_all(&map, &diags, ui::stderr_color()));
        EXIT_COMPILE_ERROR
    })?;
    match &opts.out {
        Some(out) => {
            build::write_file(Path::new(out), new.as_bytes())?;
            if !opts.quiet {
                ui::outln(out);
            }
        }
        None => ui::out(&new),
    }
    Ok(0)
}

// --------------------------------------------------------------------- emit

pub fn emit(opts: &Opts) -> Result<i32, i32> {
    let file = one_file(opts, "emit --js")?;
    let what = opts.emit.as_deref().unwrap_or("hir");
    let path = Path::new(file);
    if what == "ast" {
        let text = front::read_source(path).map_err(|message| {
            ui::error(&message);
            EXIT_COMPILE_ERROR
        })?;
        front::note_language(&text);
        let mut map = SourceMap::new();
        let id = map.add(file, text);
        let (module, diags) = front::parse(&map, id, opts.dialect.as_deref());
        ui::err(&front::render_all(&map, &diags, ui::stderr_color()));
        ui::outln(&format!("{:#?}", module.body));
        return if diags.iter().any(Diag::is_error) { Err(EXIT_COMPILE_ERROR) } else { Ok(0) };
    }
    let kind = match (&opts.target, what) {
        (Some(_), _) => Kind::parse(opts.target.as_deref()).map_err(usage)?,
        (None, "js") => Kind::Js,
        _ => Kind::Native,
    };
    let unit = front::compile_file(path, kind.sema_target(opts), opts.dialect.as_deref())?;
    clock::step("check");
    let program = unit.program()?;
    match what {
        "js" => ui::out(&build::emit_js(program, &unit.map, opts.lib).code),
        "c" => {
            let target = if kind == Kind::Wasm { CTarget::Wasm } else { CTarget::Native };
            let mode = opts.mode.unwrap_or(Mode::Release);
            ui::out(&build::emit_c(program, &unit.map, target, mode, opts.lib)?.source);
        }
        "mir" | "mir-c" => {
            let names = std::cell::RefCell::new(vec![]);
            let external = |name: &str| {
                let mut names = names.borrow_mut();
                let at = names.iter().position(|n| n == name).unwrap_or(names.len());
                if at == names.len() {
                    names.push(name.to_string());
                }
                Some(at as u32)
            };
            let Some(mut module) = wear_backend_native::lower::program(program, &unit.map, &external) else {
                ui::error("this program needs a C compiler");
                return Err(EXIT_COMPILE_ERROR);
            };
            clock::step("lower");
            if opts.mode != Some(Mode::Debug) {
                let code = wear_backend_native::encode(&module, &Default::default());
                clock::step("code");
                ui::note(&format!("{} bytes of code", code.iter().map(|c| c.bytes.len()).sum::<usize>()));
                module.funs = wear_backend_native::optimized(&module);
                clock::step("optimise");
            }
            if what == "mir" {
                module.funs.iter().for_each(|f| ui::out(&wear_backend_native::mir::dump(f)));
            } else {
                ui::out(&wear_backend_native::mirc::program(&module, &names.borrow()));
            }
        }
        _ => ui::out(&program.dump()),
    }
    Ok(0)
}
