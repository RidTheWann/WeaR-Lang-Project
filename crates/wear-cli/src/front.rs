//! Runs the compiler front end on a file and reports what it says.

use crate::json::Json;
use crate::packages::lookup::Lookup;
use crate::ui::{self, tr};
use std::cell::{OnceCell, RefCell};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use wear_ir::Program;
use wear_sema::{Home, Loader, Options, Target, Tests};
use wear_syntax::diag::{Diag, Severity};
use wear_syntax::ast::Module;
use wear_syntax::lexer::Lexed;
use wear_syntax::source::{FileId, SourceMap, Span};
use wear_syntax::ParseOptions;

/// Exit statuses of the compiler itself.
pub const EXIT_COMPILE_ERROR: i32 = 1;
pub const EXIT_USAGE: i32 = 2;
/// The compiler itself is broken (`EX_SOFTWARE`).
pub const EXIT_INTERNAL: i32 = 70;

/// Reads modules from disk, except for the ones in `overlay` (unsaved editor buffers).
#[derive(Default)]
pub struct DiskLoader {
    pub overlay: HashMap<PathBuf, String>,
    /// The main file, which tells where to look for packages.
    pub main: PathBuf,
    /// A folder that stands for the one of the project if the main file has none: a test file is not always beside the
    /// program.
    pub start: Option<PathBuf>,
    pub lookup: OnceCell<Lookup>,
    /// Every path that was asked for, found or not: `wear watch` waits for changes of these.
    pub requested: RefCell<Vec<PathBuf>>,
    /// Modules that are not UTF-8, with the byte offset where that starts.
    pub broken: RefCell<Vec<(PathBuf, usize)>>,
}

impl DiskLoader {
    /// Whether the file belongs to a package that was downloaded, and is not the one that is being looked at.
    fn is_foreign(&self, map: &SourceMap, file: FileId, main: FileId) -> bool {
        file != main && map.files.get(file.0 as usize).is_some_and(|f| self.lookup().is_installed(&f.path))
    }

    fn lookup(&self) -> &Lookup {
        self.lookup.get_or_init(|| Lookup::new(&self.main, self.start.as_deref()))
    }
}

impl Loader for DiskLoader {
    fn home(&self, path: &str) -> Home {
        self.lookup().home(path)
    }

    fn package(&self, name: &str) -> Option<String> {
        let found = self.lookup().package(name);
        self.requested.borrow_mut().append(&mut self.lookup().inputs.borrow_mut());
        found
    }

    fn packages(&self) -> Vec<String> {
        self.lookup().names()
    }

    fn tidy(&self, path: String) -> String {
        if path.starts_with("../") { self.lookup().tidy(path) } else { path }
    }

    fn advice(&self, name: &str) -> Option<(String, String)> {
        self.lookup().advice(name)
    }

    fn load(&self, path: &str) -> Option<String> {
        let path = PathBuf::from(path);
        self.requested.borrow_mut().push(path.clone());
        if !self.overlay.is_empty() {
            if let Some(text) = path.canonicalize().ok().and_then(|p| self.overlay.get(&p)) {
                return Some(text.clone());
            }
        }
        let text = String::from_utf8(std::fs::read(&path).ok()?);
        Some(text.unwrap_or_else(|e| {
            // `None` would mean "no such file". `analyse` turns the entry into an error.
            let good = e.utf8_error().valid_up_to();
            self.broken.borrow_mut().push((path, good));
            String::from_utf8_lossy(e.as_bytes()).into_owned()
        }))
    }
}

/// Text in another encoding must not be guessed at: the program would print other characters than the
/// ones its author sees, and `wear fmt` would write the damage back into the file.
fn not_utf8(shown: &str, line: usize) -> (String, String) {
    (
        format!("{shown} is not UTF-8 text (line {line}); save it as UTF-8 in your editor"),
        format!("{shown} bukan teks UTF-8 (baris {line}); simpan sebagai UTF-8 di editor Anda"),
    )
}

/// Reads the main source file or explains why that is not possible.
pub fn read_source(path: &Path) -> Result<String, String> {
    let shown = path.display();
    match std::fs::read(path) {
        Ok(bytes) => String::from_utf8(bytes).map_err(|e| {
            let good = &e.as_bytes()[..e.utf8_error().valid_up_to()];
            let (en, id) = not_utf8(&shown.to_string(), 1 + good.iter().filter(|b| **b == b'\n').count());
            tr!("{en}", "{id}")
        }),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            let mut text = tr!("file not found: {shown}", "berkas tidak ditemukan: {shown}");
            let with_ext = path.with_extension("wr");
            if path.extension().is_none() && with_ext.is_file() {
                let other = with_ext.display();
                text += &tr!(" (did you mean {other}?)", " (maksudnya {other}?)");
            }
            Err(text)
        }
        Err(_) if path.is_dir() => {
            Err(tr!("{shown} is a directory, not a .wr file", "{shown} adalah direktori, bukan berkas .wr"))
        }
        Err(e) => Err(tr!("cannot read {shown}: {e}", "tidak bisa membaca {shown}: {e}")),
    }
}

/// Result of the front end.
pub struct Unit {
    pub map: SourceMap,
    /// Everything that was found; contains an error exactly when `program` is None.
    pub diags: Vec<Diag>,
    pub program: Option<Program>,
    /// Files the result depends on, the main file first.
    pub inputs: Vec<PathBuf>,
}

impl Unit {
    /// The program, or the exit status when there were errors.
    pub fn program(&self) -> Result<&Program, i32> {
        self.program.as_ref().ok_or(EXIT_COMPILE_ERROR)
    }
}

static STRICT: AtomicBool = AtomicBool::new(false);

/// `--strict`, for everything that this process compiles.
pub fn set_strict() {
    STRICT.store(true, Ordering::Relaxed);
}

pub fn is_strict() -> bool {
    STRICT.load(Ordering::Relaxed)
}

/// Compiles `text`, the contents of `path`, up to the typed IR. Messages are in the language of the text from now on, if
/// the user has not chosen one.
pub fn analyse(path: &Path, text: String, target: Target, dialect: Option<&str>, loader: DiskLoader, tests: Tests) -> Unit {
    // The map drops a byte order mark. A `#lang` line behind one does not count for the language of messages.
    let marked = text.starts_with('\u{feff}').then(|| wear_syntax::dialect::detect(&text));
    let mut map = SourceMap::new();
    let main = map.add(path.to_string_lossy(), text);
    let (lang, read) = map.language(main);
    ui::set_source_lang(marked.unwrap_or(lang));
    compile((map, main, read), path, target, dialect, loader, tests)
}

/// The same for a part of a session: the language of the messages stays as it is.
pub fn analyse_entry(path: &Path, text: String, target: Target, dialect: Option<&str>, loader: DiskLoader) -> Unit {
    let mut map = SourceMap::new();
    let main = map.add(path.to_string_lossy(), text);
    compile((map, main, None), path, target, dialect, loader, Tests::LeaveOut)
}

fn compile(source: (SourceMap, FileId, Option<Lexed>), path: &Path, target: Target, dialect: Option<&str>, mut loader: DiskLoader, tests: Tests) -> Unit {
    let (mut map, main, read) = source;
    loader.main = path.to_path_buf();
    let options = Options { target, dialect: dialect.map(String::from), strict: STRICT.load(Ordering::Relaxed), tests };
    let mut result = wear_sema::compile_read(&mut map, main, read, &loader, &options);
    // Nobody can repair the code of an installed package here.
    let (Ok(wear_sema::Output { warnings: diags, .. }) | Err(diags)) = &mut result;
    diags.retain(|d| d.is_error() || !loader.is_foreign(&map, d.span.file, main));
    let broken = loader.broken.into_inner();
    let mut inputs = vec![path.to_path_buf()];
    for file in loader.requested.into_inner() {
        if !inputs.contains(&file) {
            inputs.push(file);
        }
    }
    if !broken.is_empty() {
        let diags = broken.iter().map(|(path, good)| encoding_error(&map, main, path, *good)).collect();
        return Unit { map, diags, program: None, inputs };
    }
    if let (Ok(output), true) = (&result, verifying()) {
        if let Err(problems) = wear_ir::verify::verify(&output.program) {
            panic!("invalid program after semantic analysis:\n{}", problems.join("\n"));
        }
    }
    if let (Ok(output), true) = (&mut result, target != Target::Native) {
        let problems = wear_backend_js::gpu::check(&mut output.program);
        if !problems.is_empty() {
            return Unit { map, diags: problems, program: None, inputs };
        }
    }
    match result {
        Ok(output) => Unit { map, diags: output.warnings, program: Some(output.program), inputs },
        // Never let a program fail without a reason.
        Err(diags) if !diags.iter().any(Diag::is_error) => panic!("the program was rejected without an error"),
        Err(diags) => Unit { map, diags, program: None, inputs },
    }
}

fn encoding_error(map: &SourceMap, main: FileId, path: &Path, good: usize) -> Diag {
    let shown = path.to_string_lossy();
    // The map drops a byte order mark, so offsets can be 3 bytes smaller there.
    let found = map.files.iter().enumerate().filter(|(_, f)| f.path == shown).find_map(|(i, f)| {
        let (at, c) = f.text.char_indices().find(|(at, c)| *c == '\u{fffd}' && at + 3 >= good)?;
        Some(Span::new(FileId(i as u32), at, at + c.len_utf8()))
    });
    let line = found.map_or(1, |span| map.line_col(span.file, span.lo).0);
    let (en, id) = not_utf8(&shown, line);
    Diag::error(found.unwrap_or(Span::new(main, 0, 0)), en, id)
}

/// The tests check the invariants between front end and backends for every program.
pub fn verifying() -> bool {
    std::env::var_os("WEAR_VERIFY").is_some_and(|v| !v.is_empty() && v != "0")
}

/// [`analyse`] for a file on disk. Prints diagnostics to stderr; the error is the exit status.
pub fn compile_file(path: &Path, target: Target, dialect: Option<&str>) -> Result<Unit, i32> {
    let text = read_source(path).map_err(|message| {
        ui::error(&message);
        EXIT_COMPILE_ERROR
    })?;
    let unit = analyse(path, text, target, dialect, DiskLoader::default(), Tests::LeaveOut);
    ui::err(&render_all(&unit.map, &unit.diags, ui::stderr_color()));
    Ok(unit)
}

/// Lets diagnostics default to the language the program is written in.
pub fn note_language(text: &str) {
    ui::set_source_lang(wear_syntax::dialect::detect(text));
}

/// All diagnostics and a line that counts them.
pub fn render_all(map: &SourceMap, diags: &[Diag], color: bool) -> String {
    let mut lines: HashMap<(FileId, &str), Vec<usize>> = HashMap::new();
    for (d, mistake) in diags.iter().filter_map(|d| Some((d, repeated(d)?))) {
        lines.entry((d.span.file, mistake)).or_default().push(map.line_col(d.span.file, d.span.lo).0);
    }
    let mut out = String::new();
    let mut errors = 0;
    for diag in diags {
        let mut others = vec![];
        if let Some(mistake) = repeated(diag) {
            // The first one stands for all of them.
            let Some(all) = lines.remove(&(diag.span.file, mistake)) else { continue };
            others = all;
            let here = others[0];
            others.retain(|l| *l != here);
            others.sort();
            others.dedup();
        }
        errors += diag.is_error() as usize;
        out.push_str(&diag.render(map, ui::lang(), color));
        if !others.is_empty() {
            out.push_str(&same_in(&others));
        }
        out.push('\n');
    }
    if errors > 1 {
        out.push_str(&tr!("{errors} errors\n", "{errors} galat\n"));
    }
    out
}

/// One missing line makes a name unknown wherever it is used: that is one mistake. A program that was written for
/// Python hardly ever looks whether there is a value.
fn repeated(d: &Diag) -> Option<&str> {
    let text = d.msg.en.as_str();
    if !d.is_error() && text.contains(wear_sema::MAY_BE_NONE) {
        return Some(wear_sema::MAY_BE_NONE);
    }
    ["unknown name `", "unknown function `", "unknown type `"].iter().any(|s| text.starts_with(s)).then_some(text)
}

fn same_in(lines: &[usize]) -> String {
    const MOST: usize = 10;
    let shown = lines.iter().take(MOST).map(usize::to_string).collect::<Vec<_>>().join(", ");
    match lines.len().saturating_sub(MOST) {
        0 if lines.len() == 1 => tr!("note: also in line {shown}\n", "catatan: juga di baris {shown}\n"),
        0 => tr!("note: also in lines {shown}\n", "catatan: juga di baris {shown}\n"),
        more => tr!("note: also in lines {shown} and {more} more\n", "catatan: juga di baris {shown} dan {more} lagi\n"),
    }
}

fn position(map: &SourceMap, span: Span) -> [(&'static str, Json); 5] {
    if map.files.is_empty() {
        return [
            ("file", Json::Null),
            ("line", Json::num(1)),
            ("col", Json::num(1)),
            ("endLine", Json::num(1)),
            ("endCol", Json::num(1)),
        ];
    }
    let (line, col) = map.line_col(span.file, span.lo);
    let (end_line, end_col) = map.line_col(span.file, span.hi.max(span.lo));
    [
        ("file", Json::str(map.file(span.file).path.clone())),
        ("line", Json::num(line)),
        ("col", Json::num(col)),
        ("endLine", Json::num(end_line)),
        ("endCol", Json::num(end_col)),
    ]
}

/// One diagnostic for editors and scripts. `message` is in the selected language; `en` and `id` are
/// always present.
pub fn diag_to_json(map: &SourceMap, diag: &Diag) -> Json {
    let lang = ui::lang();
    let severity = if diag.severity == Severity::Error { "error" } else { "warning" };
    let notes = diag.notes.iter().map(|(span, msg)| {
        let mut pairs = position(map, *span).to_vec();
        pairs.push(("message", Json::str(msg.get(lang))));
        Json::Obj(pairs.into_iter().map(|(k, v)| (k.to_string(), v)).collect())
    });
    let mut pairs = vec![("severity", Json::str(severity))];
    pairs.extend(position(map, diag.span));
    pairs.extend([
        ("message", Json::str(diag.msg.get(lang))),
        ("en", Json::str(diag.msg.en.clone())),
        ("id", Json::str(diag.msg.id.clone())),
        ("help", diag.help.as_ref().map_or(Json::Null, |h| Json::str(h.get(lang)))),
        ("notes", Json::Arr(notes.collect())),
    ]);
    Json::Obj(pairs.into_iter().map(|(k, v)| (k.to_string(), v)).collect())
}

/// Parses one file without looking at its imports.
pub fn parse(map: &SourceMap, file: FileId, dialect: Option<&str>) -> (Module, Vec<Diag>) {
    wear_syntax::parse_module(map, file, &parse_options(dialect))
}

pub fn parse_options(dialect: Option<&str>) -> ParseOptions {
    ParseOptions { dialect: dialect.map(String::from), ..Default::default() }
}
