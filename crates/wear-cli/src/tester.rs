//! `wear test`: runs the tests of a project: `test "...": ...`, functions called `test_...` and the classes of `unittest`.
//!
//! Every file with tests becomes one program, and every test is a run of it: a test that changes global variables,
//! loops for ever or ends the program disturbs no other one, and all processors have something to do.

use crate::args::{Mode, Opts};
use crate::build::Kind;
use crate::front::{self, DiskLoader, EXIT_COMPILE_ERROR, EXIT_USAGE};
use crate::proc::{self, Captured};
use crate::run::{self, Runnable};
use crate::ui::{self, tr};
use crate::again;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use wear_sema::Tests;
use wear_syntax::diag::{Diag, Lang};
use wear_syntax::source::SourceMap;
use wear_syntax::token::Kw;

const LIMIT: u64 = 60;
/// Folders with files that belong to somebody else or that a program has made.
const FOREIGN: [&str; 5] = ["wear_modules", "node_modules", "target", "build", "dist"];
/// More lines than this of what a failed test has printed are left out.
const MAX_LINES: usize = 60;
/// The status of `unittest` if there was nothing to run.
const NO_TESTS: i32 = 5;

struct File {
    path: PathBuf,
    shown: String,
    /// See [`DiskLoader::start`].
    start: PathBuf,
}

/// What the text of a file tells.
struct Look {
    lang: Lang,
    tests: Vec<String>,
    /// `Class.method`, if the file uses `unittest`.
    unittest: Option<Vec<String>>,
    /// The file has a mistake, and whether it seems to have tests that are wanted.
    broken: Option<bool>,
    /// The status by which its program says that a test has passed.
    passed: i32,
}

/// One way to run one file.
struct Suite<'a> {
    file: &'a File,
    look: &'a Look,
    tests: Vec<Wanted>,
    kind: Kind,
}

#[derive(Clone)]
struct Wanted {
    /// Its place in the file.
    number: usize,
    name: String,
    /// All classes of `unittest`, or these classes and methods.
    unittest: Option<Vec<String>>,
}

enum Outcome {
    Pass(Duration),
    Fail(String),
    /// There was nothing to run.
    Nothing,
}

/// Files as they were asked for, and words that the name of a file or a test contains.
fn wanted(opts: &Opts) -> Result<(Vec<File>, Vec<String>, bool), i32> {
    let (paths, words): (Vec<&String>, Vec<&String>) = opts.files.iter().partition(|f| Path::new(f).exists());
    if let Some(missing) = words.iter().find(|w| w.ends_with(".wr")) {
        ui::error(&tr!("there is no file {missing}", "tidak ada berkas {missing}"));
        return Err(EXIT_USAGE);
    }
    let mut files = BTreeMap::new();
    let all = vec![".".to_string()];
    let named = paths.iter().all(|p| Path::new(p).is_file()) && !paths.is_empty();
    for path in if paths.is_empty() { all.iter().collect() } else { paths } {
        let path = Path::new(path);
        let start = start_of(path);
        find(path, &mut |file| _ = files.entry(file.strip_prefix(".").unwrap_or(&file).to_path_buf()).or_insert(start.clone()));
    }
    let file = |(path, start): (PathBuf, PathBuf)| File { shown: path.display().to_string(), path, start };
    Ok((files.into_iter().map(file).collect(), words.into_iter().cloned().collect(), named))
}

/// The folder that stands for the one of the program, which may lie above the file with the tests: the current folder, or
/// the one that was asked for if it is elsewhere.
fn start_of(asked: &Path) -> PathBuf {
    let folder = if asked.is_dir() { asked } else { asked.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new(".")) };
    let here = || Some(folder.canonicalize().ok()?.starts_with(Path::new(".").canonicalize().ok()?));
    if here() == Some(true) { ".".into() } else { folder.to_path_buf() }
}

fn find(path: &Path, out: &mut impl FnMut(PathBuf)) {
    if path.is_file() {
        return out(path.to_path_buf());
    }
    for entry in std::fs::read_dir(path).into_iter().flatten().flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        let Ok(kind) = entry.file_type() else { continue };
        let below = entry.path();
        // Links to folders are not followed: one that leads to a folder above would never end.
        if if kind.is_dir() { !FOREIGN.contains(&&*name) } else { name.ends_with(".wr") && below.is_file() } && !name.starts_with('.') {
            find(&below, out);
        }
    }
}

fn look_into(file: &File, words: &[String], opts: &Opts) -> Look {
    let bytes = std::fs::read(&file.path).unwrap_or_default();
    let is_text = std::str::from_utf8(&bytes).is_ok();
    let text = String::from_utf8_lossy(&bytes).into_owned();
    // A program may end itself with any status, but hardly with one that it does not name.
    let passed = (86..126).find(|n| !text.contains(&n.to_string())).unwrap_or(86);
    let fits = |w: &String| file.shown.contains(w.as_str()) || text.contains(w.as_str());
    let may_have_tests = seems_to_have_tests(&text) && words.iter().all(fits);
    let mut map = SourceMap::new();
    let id = map.add(file.path.to_string_lossy(), text);
    let (lang, _) = map.language(id);
    let (module, diags) = wear_syntax::parse_read(&map, id, &front::parse_options(opts.dialect.as_deref()), None);
    Look {
        lang,
        tests: wear_sema::list_tests(&module.body).into_iter().map(|t| t.name).collect(),
        unittest: wear_sema::list_unittest(&module.body),
        broken: (!is_text || diags.iter().any(Diag::is_error)).then_some(may_have_tests),
        passed,
    }
}

/// For a text that cannot be read as a program.
fn seems_to_have_tests(text: &str) -> bool {
    let tables = wear_syntax::dialect::all().iter().flat_map(|d| &d.keywords);
    let test: Vec<&str> = tables.filter(|k| k.0 == Kw::Test).flat_map(|k| &k.1).map(|w| w.text.as_str()).collect();
    let is_test = |line: &str| {
        let line = line.trim_start();
        let (word, rest) = line.split_at(line.find(|c: char| !c.is_alphanumeric()).unwrap_or(line.len()));
        test.contains(&word) && rest.trim_start().starts_with(['"', '\''])
            || line.split_whitespace().take(3).any(|w| w.starts_with("test_") && w.contains('('))
    };
    text.contains("unittest") || text.lines().any(is_test)
}

/// The tests of a file whose name, or the name of the file, contains all the words.
fn chosen(file: &File, look: &Look, words: &[String]) -> Vec<Wanted> {
    let fits = |name: &str| words.iter().all(|w| file.shown.contains(w.as_str()) || name.contains(w.as_str()));
    let named = look.tests.iter().enumerate().filter(|t| fits(t.1));
    let mut out: Vec<Wanted> = named.map(|(number, name)| Wanted { number, name: name.clone(), unittest: None }).collect();
    let number = look.tests.len();
    let Some(methods) = &look.unittest else { return out };
    if fits("unittest") {
        out.push(Wanted { number, name: "unittest".into(), unittest: Some(vec![]) });
        return out;
    }
    let mut only: Vec<String> = vec![];
    for method in methods.iter().filter(|m| fits(m)) {
        // All of the class, also what it gets from a class in another file.
        let class = method.split('.').next().filter(|c| fits(c));
        let name = class.unwrap_or(method);
        if !only.iter().any(|n| n == name) {
            only.push(name.to_string());
        }
    }
    if !only.is_empty() {
        out.push(Wanted { number, name: format!("unittest {}", only.join(" ")), unittest: Some(only) });
    }
    out
}

/// The language of most files.
fn common<'a>(looks: impl Iterator<Item = &'a Look>) -> Lang {
    let score: i64 = looks.map(|l| if l.lang == Lang::Id { 1 } else { -1 }).sum();
    if score > 0 { Lang::Id } else { Lang::En }
}

/// Calls `work` for all of 0..n on every processor. The compiler needs a large stack.
fn in_parallel<T: Send>(n: usize, stack: usize, work: impl Fn(usize) -> T + Sync) -> Vec<T> {
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get()).min(n.max(1));
    let next = AtomicUsize::new(0);
    let results: Vec<Mutex<Option<T>>> = (0..n).map(|_| Mutex::new(None)).collect();
    std::thread::scope(|scope| {
        for _ in 0..threads {
            let run = || loop {
                let i = next.fetch_add(1, Ordering::Relaxed);
                if i >= n {
                    break;
                }
                let result = work(i);
                *results[i].lock().unwrap_or_else(|e| e.into_inner()) = Some(result);
            };
            if let Err(e) = std::thread::Builder::new().stack_size(stack).spawn_scoped(scope, run) {
                ui::error(&e.to_string());
            }
        }
    });
    results.into_iter().filter_map(|r| r.into_inner().unwrap_or_else(|e| e.into_inner())).collect()
}

pub fn test(opts: &Opts) -> Result<i32, i32> {
    let begin = Instant::now();
    let (files, words, named) = wanted(opts)?;
    let kinds = match &opts.target {
        None => vec![run::run_kind(opts)?],
        Some(list) => {
            let one = |t: &str| run::run_kind(&Opts { target: Some(t.to_string()), ..opts.clone() });
            list.split(',').map(one).collect::<Result<Vec<_>, _>>()?
        }
    };
    let looks = in_parallel(files.len(), crate::STACK / 8, |i| look_into(&files[i], &words, opts));
    let mut suites = vec![];
    let mut ignored = vec![];
    for (file, look) in files.iter().zip(&looks) {
        let tests = chosen(file, look, &words);
        if tests.is_empty() && !look.broken.is_some_and(|likely| likely || named) {
            ignored.extend(look.broken.map(|_| &file.shown));
            continue;
        }
        suites.extend(kinds.iter().map(|kind| Suite { file, look, tests: tests.clone(), kind: kind.clone() }));
    }
    // What belongs to one file is said in its language, see `build`.
    let lang = if suites.is_empty() { common(looks.iter()) } else { common(suites.iter().map(|s| s.look)) };
    ui::set_source_lang(lang);
    match &ignored[..] {
        [] => {}
        [file] => ui::note(&tr!("{file} has syntax errors and was not looked at", "{file} berisi salah tulis dan tidak dilihat")),
        [first, ..] => {
            let n = ignored.len();
            ui::note(&tr!("{n} files have syntax errors and were not looked at, the first is {first}", "{n} berkas berisi salah tulis dan tidak dilihat, yang pertama {first}"));
        }
    }

    let built = in_parallel(suites.len(), crate::STACK / 2, |i| build(&suites[i], opts));
    let jobs: Vec<(usize, usize)> = (0..suites.len()).flat_map(|s| (0..suites[s].tests.len()).map(move |t| (s, t))).collect();
    let report = Mutex::new(Report::new(&suites, &built, opts.verbose, kinds.len() > 1));
    report.lock().unwrap_or_else(|e| e.into_inner()).show();
    let limit = Duration::from_secs(opts.timeout.unwrap_or(LIMIT));
    in_parallel(jobs.len(), 1 << 20, |i| {
        let (s, t) = jobs[i];
        let Ok((runnable, _)) = &built[s] else { return };
        ui::set_source_lang(lang);
        let outcome = run_one(&suites[s], &suites[s].tests[t], runnable, opts, limit);
        let mut report = report.lock().unwrap_or_else(|e| e.into_inner());
        report.outcomes[s][t] = Some(outcome);
        report.show();
    });
    let report = report.into_inner().unwrap_or_else(|e| e.into_inner());
    if let Some(status) = report.summary(begin.elapsed()) {
        return Ok(status);
    }
    ui::error(&if words.is_empty() { tr!("no tests found", "tidak ada uji yang ditemukan") } else { tr!("no test matches", "tidak ada uji yang cocok") });
    ui::help(&tr!(
        "a test looks like this: test \"adds\": assert add(1, 2) == 3",
        "sebuah uji ditulis begini: uji \"menjumlah\": pastikan tambah(1, 2) == 3"
    ));
    Err(EXIT_COMPILE_ERROR)
}

/// The program, and warnings; or the errors.
fn build(suite: &Suite, opts: &Opts) -> Result<(Runnable, String), String> {
    let (path, start) = (&suite.file.path, &suite.file.start);
    let opts = Opts { target: None, ..opts.clone() };
    let what = format!("test {}", start.display());
    let is_native = suite.kind == Kind::Native;
    if let Some(file) = is_native.then(|| again::find(path, &opts, &what)).flatten() {
        return Ok((Runnable::quick(file), String::new()));
    }
    ui::set_source_lang(suite.look.lang);
    let color = ui::stdout_color();
    let before = again::before();
    let text = front::read_source(path).map_err(|e| ui::error_line(&e, color))?;
    let loader = DiskLoader { start: Some(start.clone()), ..DiskLoader::default() };
    let unit = front::analyse(path, text, suite.kind.sema_target(&opts), opts.dialect.as_deref(), loader, Tests::Run);
    let shown = front::render_all(&unit.map, &unit.diags, color);
    if unit.program().is_err() {
        return Err(shown);
    }
    let failed = |_| tr!("the program could not be built", "program tidak bisa dibangun");
    let runnable = run::prepare(&unit, &suite.kind, opts.mode.unwrap_or(Mode::Quick), &opts).map_err(failed)?;
    if runnable.quick && unit.diags.is_empty() {
        again::remember(path, &opts, &what, &unit.inputs, &before, &runnable.file);
    }
    Ok((runnable, shown))
}

fn run_one(suite: &Suite, test: &Wanted, runnable: &Runnable, opts: &Opts, limit: Duration) -> Outcome {
    let mut cmd = runnable.command(&opts.args);
    let words = [test.number.to_string(), suite.look.passed.to_string()].into_iter().chain(test.unittest.iter().flatten().cloned());
    cmd.env("WEAR_TEST", words.collect::<Vec<_>>().join(" "));
    match proc::capture_alone(cmd, limit) {
        Err(e) => Outcome::Fail(e.to_string()),
        Ok(got) if got.code == Some(suite.look.passed) => Outcome::Pass(got.elapsed),
        Ok(got) if got.code == Some(NO_TESTS) && test.unittest.is_some() => Outcome::Nothing,
        Ok(got) => Outcome::Fail(what_happened(&got, limit, test.unittest.is_some())),
    }
}

fn what_happened(got: &Captured, limit: Duration, unittest: bool) -> String {
    let mut text = got.out();
    if !text.is_empty() && !text.ends_with('\n') {
        text.push('\n');
    }
    let err = got.err();
    text += &err;
    if !text.is_empty() && !text.ends_with('\n') {
        text.push('\n');
    }
    let says = |label: &str| err.lines().any(|l| l.starts_with(label));
    match got.code {
        None => {
            let n = limit.as_secs();
            text += &tr!("stopped: it ran for more than {n} s\n", "dihentikan: berjalan lebih dari {n} detik\n");
        }
        Some(0) => text += &tr!("the program ended before the test did\n", "program berakhir sebelum uji selesai\n"),
        // These tell the reason themselves.
        Some(1) if unittest || says("error: ") => {}
        Some(101) if says("panic: ") => {}
        Some(code) => text += &tr!("the program ended with status {code}\n", "program berakhir dengan status {code}\n"),
    }
    text
}

/// Shows the files in order, each as soon as all its tests have run.
struct Report<'a> {
    suites: &'a [Suite<'a>],
    built: &'a [Result<(Runnable, String), String>],
    outcomes: Vec<Vec<Option<Outcome>>>,
    shown: usize,
    verbose: bool,
    targets: bool,
    color: bool,
}

impl Report<'_> {
    fn new<'a>(suites: &'a [Suite<'a>], built: &'a [Result<(Runnable, String), String>], verbose: bool, targets: bool) -> Report<'a> {
        let outcomes = suites.iter().map(|s| s.tests.iter().map(|_| None).collect()).collect();
        Report { suites, built, outcomes, shown: 0, verbose, targets, color: ui::stdout_color() }
    }

    fn tint(&self, color: u8, text: &str) -> String {
        if self.color { format!("\x1b[{color}m{text}\x1b[0m") } else { text.to_string() }
    }

    fn show(&mut self) {
        while let Some(suite) = self.suites.get(self.shown) {
            let outcomes = &self.outcomes[self.shown];
            let target = match &suite.kind {
                _ if !self.targets => "",
                Kind::Js => " [js]",
                Kind::Wasm => " [wasm]",
                _ => " [native]",
            };
            let title = format!("{}{target}", suite.file.shown);
            match &self.built[self.shown] {
                Err(errors) => ui::out(&format!("{} {title}\n{}", self.tint(31, "✗"), indent(errors, 2))),
                Ok(_) if outcomes.iter().any(Option::is_none) => return,
                Ok((_, warnings)) => {
                    let ran: Vec<(&str, &Outcome)> = suite.tests.iter().map(|t| t.name.as_str()).zip(outcomes.iter().flatten()).collect();
                    let ran: Vec<_> = ran.into_iter().filter(|r| !matches!(r.1, Outcome::Nothing)).collect();
                    if !ran.is_empty() {
                        ui::out(&self.one_file(&title, warnings, &ran));
                    }
                }
            }
            self.shown += 1;
        }
    }

    fn one_file(&self, title: &str, warnings: &str, ran: &[(&str, &Outcome)]) -> String {
        let time: Duration = ran.iter().map(|r| if let Outcome::Pass(t) = r.1 { *t } else { Duration::ZERO }).sum();
        let failed = ran.iter().any(|r| matches!(r.1, Outcome::Fail(_)));
        let (n, ms) = (ran.len(), time.as_secs_f64() * 1000.0);
        let sign = if failed { self.tint(31, "✗") } else { self.tint(32, "✓") };
        let count = if n == 1 { tr!("1 test", "1 uji") } else { tr!("{n} tests", "{n} uji") };
        let mut text = format!("{sign} {title}  {}\n", self.tint(2, &format!("{count}, {ms:.1} ms")));
        text += &indent(warnings, 2);
        for (name, outcome) in ran {
            match outcome {
                Outcome::Pass(t) if self.verbose => {
                    let time = format!("{:.1} ms", t.as_secs_f64() * 1000.0);
                    text += &format!("  {} {name}  {}\n", self.tint(32, "✓"), self.tint(2, &time));
                }
                Outcome::Fail(why) => text += &format!("  {} {name}\n{}", self.tint(31, "✗"), indent(&clip(why), 6)),
                _ => {}
            }
        }
        text
    }

    /// Shows the last line and gives the exit status, if there was anything to run.
    fn summary(&self, time: Duration) -> Option<i32> {
        let count = |is: fn(&Outcome) -> bool| self.outcomes.iter().flatten().flatten().filter(|o| is(o)).count();
        let passed = count(|o| matches!(o, Outcome::Pass(_)));
        let failed = count(|o| matches!(o, Outcome::Fail(_)));
        let broken = self.built.iter().filter(|b| b.is_err()).count();
        if passed + failed + broken == 0 {
            return None;
        }
        let mut parts = vec![tr!("{passed} passed", "{passed} lulus")];
        if failed > 0 {
            parts.push(tr!("{failed} failed", "{failed} gagal"));
        }
        if broken == 1 {
            parts.push(tr!("1 file with errors", "1 berkas berisi galat"));
        } else if broken > 1 {
            parts.push(tr!("{broken} files with errors", "{broken} berkas berisi galat"));
        }
        let bad = failed + broken > 0;
        let text = self.tint(if bad { 31 } else { 32 }, &parts.join(", "));
        let ms = time.as_secs_f64() * 1000.0;
        ui::outln(&tr!("\n{text} in {ms:.0} ms", "\n{text} dalam {ms:.0} ms"));
        Some(if bad { EXIT_COMPILE_ERROR } else { 0 })
    }
}

fn indent(text: &str, by: usize) -> String {
    text.lines().map(|l| if l.is_empty() { "\n".to_string() } else { format!("{:by$}{l}\n", "") }).collect()
}

/// The last lines tell why it failed.
fn clip(text: &str) -> String {
    let lines: Vec<&str> = text.lines().collect();
    if lines.len() <= MAX_LINES {
        return text.to_string();
    }
    let left_out = lines.len() - MAX_LINES;
    format!("{}\n{}", tr!("({left_out} lines left out)", "({left_out} baris tidak ditampilkan)"), lines[left_out..].join("\n"))
}
