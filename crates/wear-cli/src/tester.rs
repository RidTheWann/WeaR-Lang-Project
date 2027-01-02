//! `wear test`: runs the tests of a project, `test "...": ...` and functions called `test_...`.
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
use std::collections::BTreeSet;
use std::io::IsTerminal;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use wear_sema::Tests;
use wear_syntax::ast::{Import, StmtKind};
use wear_syntax::diag::Diag;
use wear_syntax::source::SourceMap;

const LIMIT: u64 = 60;
/// Folders with files that belong to somebody else or that a program has made.
const FOREIGN: [&str; 5] = ["wear_modules", "node_modules", "target", "build", "dist"];
/// More lines than this of what a failed test has printed are left out.
const MAX_LINES: usize = 60;

/// One way to run one file.
struct Suite {
    path: PathBuf,
    shown: String,
    /// The number in the file, and the name.
    tests: Vec<(usize, String)>,
    /// A program of its own with `unittest`.
    whole: bool,
    kind: Kind,
}

enum Outcome {
    Pass(Duration),
    Fail(String),
}

/// Files as they were asked for, and words that the name of a file or a test contains.
fn wanted(opts: &Opts) -> Result<(Vec<PathBuf>, Vec<String>, bool), i32> {
    let (paths, words): (Vec<&String>, Vec<&String>) = opts.files.iter().partition(|f| Path::new(f).exists());
    if let Some(missing) = words.iter().find(|w| w.ends_with(".wr")) {
        ui::error(&tr!("there is no file {missing}", "tidak ada berkas {missing}"));
        return Err(EXIT_USAGE);
    }
    let mut files = BTreeSet::new();
    let all = vec![".".to_string()];
    let named = paths.iter().all(|p| Path::new(p).is_file()) && !paths.is_empty();
    for path in if paths.is_empty() { all.iter().collect() } else { paths } {
        find(Path::new(path), &mut files);
    }
    Ok((files.into_iter().collect(), words.into_iter().cloned().collect(), named))
}

fn find(path: &Path, out: &mut BTreeSet<PathBuf>) {
    if path.is_file() {
        out.insert(path.strip_prefix(".").unwrap_or(path).to_path_buf());
        return;
    }
    for entry in std::fs::read_dir(path).into_iter().flatten().flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        // A link to a folder above would never end.
        let Ok(kind) = entry.file_type() else { continue };
        if kind.is_dir() && !name.starts_with('.') && !FOREIGN.contains(&&*name) || !kind.is_dir() && name.ends_with(".wr") {
            find(&entry.path(), out);
        }
    }
}

enum Found {
    Nothing,
    Tests(Vec<String>),
    /// It runs its tests itself.
    Unittest,
    Broken,
}

fn look_into(path: &Path, opts: &Opts) -> Found {
    let Ok(text) = front::read_source(path) else { return Found::Broken };
    let mut map = SourceMap::new();
    let file = map.add(path.to_string_lossy(), text);
    let (module, diags) = wear_syntax::parse_read(&map, file, &front::parse_options(opts.dialect.as_deref()), None);
    let tests: Vec<String> = wear_sema::list_tests(&module.body).into_iter().map(|t| t.name).collect();
    let unittest = module.body.iter().any(|s| match &s.kind {
        StmtKind::Import(Import::Module { path, .. } | Import::From { path, .. }) => path.len() == 1 && &*path[0].name == "unittest",
        _ => false,
    });
    match () {
        _ if unittest => Found::Unittest,
        _ if !tests.is_empty() => Found::Tests(tests),
        _ if diags.iter().any(Diag::is_error) => Found::Broken,
        _ => Found::Nothing,
    }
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
    let start = Instant::now();
    let (files, words, named) = wanted(opts)?;
    let kinds = match &opts.target {
        None => vec![run::run_kind(opts)?],
        Some(list) => {
            let one = |t: &str| run::run_kind(&Opts { target: Some(t.to_string()), ..opts.clone() });
            list.split(',').map(one).collect::<Result<Vec<_>, _>>()?
        }
    };
    let found = in_parallel(files.len(), crate::STACK / 8, |i| look_into(&files[i], opts));
    let mut suites = vec![];
    let mut broken = vec![];
    for (path, found) in files.iter().zip(found) {
        let shown = path.display().to_string();
        let fits = |name: &str| words.iter().all(|w| shown.contains(w.as_str()) || name.contains(w.as_str()));
        let (tests, whole) = match found {
            Found::Nothing => continue,
            Found::Broken if named => (vec![], true),
            Found::Broken => {
                broken.push(shown);
                continue;
            }
            Found::Tests(names) => (names.into_iter().enumerate().filter(|t| fits(&t.1)).collect(), false),
            Found::Unittest => ([(0, "unittest".to_string())].into_iter().filter(|t| fits(&t.1)).collect(), true),
        };
        if tests.is_empty() && !(whole && named) {
            continue;
        }
        for kind in &kinds {
            suites.push(Suite { path: path.clone(), shown: shown.clone(), tests: tests.clone(), whole, kind: kind.clone() });
        }
    }
    if let [first, rest @ ..] = &broken[..] {
        let n = rest.len() + 1;
        ui::note(&tr!("{n} files have syntax errors and were not looked at, the first is {first}", "{n} berkas berisi salah tulis dan tidak dilihat, yang pertama {first}"));
    }
    if suites.is_empty() {
        ui::error(&if words.is_empty() { tr!("no tests found", "tidak ada uji yang ditemukan") } else { tr!("no test matches", "tidak ada uji yang cocok") });
        ui::help(&tr!(
            "a test looks like this: test \"adds\": assert add(1, 2) == 3",
            "sebuah uji ditulis begini: uji \"menjumlah\": pastikan tambah(1, 2) == 3"
        ));
        return Err(EXIT_COMPILE_ERROR);
    }

    let built = in_parallel(suites.len(), crate::STACK / 2, |i| build(&suites[i], opts));
    let jobs: Vec<(usize, usize)> = (0..suites.len()).flat_map(|s| (0..suites[s].tests.len()).map(move |t| (s, t))).collect();
    let report = Mutex::new(Report::new(&suites, &built, opts.verbose, kinds.len() > 1));
    report.lock().unwrap_or_else(|e| e.into_inner()).show();
    let limit = Duration::from_secs(opts.timeout.unwrap_or(LIMIT));
    in_parallel(jobs.len(), 1 << 20, |i| {
        let (s, t) = jobs[i];
        let Ok((runnable, _)) = &built[s] else { return };
        let outcome = run_one(&suites[s], t, runnable, opts, limit);
        let mut report = report.lock().unwrap_or_else(|e| e.into_inner());
        report.outcomes[s][t] = Some(outcome);
        report.show();
    });
    let report = report.into_inner().unwrap_or_else(|e| e.into_inner());
    Ok(report.summary(start.elapsed()))
}

/// The program, and warnings; or the errors.
fn build(suite: &Suite, opts: &Opts) -> Result<(Runnable, String), String> {
    let opts = Opts { target: None, ..opts.clone() };
    let what = if suite.whole { "" } else { "test" };
    let is_native = suite.kind == Kind::Native;
    if let Some(file) = is_native.then(|| again::find(&suite.path, &opts, what)).flatten() {
        return Ok((Runnable::quick(file), String::new()));
    }
    let before = again::before();
    let text = front::read_source(&suite.path)?;
    let tests = if suite.whole { Tests::LeaveOut } else { Tests::Run };
    let unit = front::analyse(&suite.path, text, suite.kind.sema_target(&opts), opts.dialect.as_deref(), DiskLoader::default(), tests);
    let shown = front::render_all(&unit.map, &unit.diags, ui::stderr_color());
    if unit.program().is_err() {
        return Err(shown);
    }
    let failed = |_| tr!("the program could not be built", "program tidak bisa dibangun");
    let runnable = run::prepare(&unit, &suite.kind, opts.mode.unwrap_or(Mode::Quick), &opts).map_err(failed)?;
    if runnable.quick && unit.diags.is_empty() {
        again::remember(&suite.path, &opts, what, &unit.inputs, &before, &runnable.file);
    }
    Ok((runnable, shown))
}

fn run_one(suite: &Suite, test: usize, runnable: &Runnable, opts: &Opts, limit: Duration) -> Outcome {
    let mut cmd = runnable.command(&opts.args);
    cmd.env("WEAR_TEST", suite.tests[test].0.to_string());
    let got = match proc::capture(cmd, b"", limit) {
        Ok(got) => got,
        Err(e) => return Outcome::Fail(e.to_string()),
    };
    let passed = if suite.whole { 0 } else { wear_sema::PASSED };
    if got.code == Some(passed) { Outcome::Pass(got.elapsed) } else { Outcome::Fail(what_happened(&got, limit)) }
}

fn what_happened(got: &Captured, limit: Duration) -> String {
    let mut text = got.out();
    if !text.is_empty() && !text.ends_with('\n') {
        text.push('\n');
    }
    text += &got.err();
    match got.code {
        None => {
            let n = limit.as_secs();
            text += &tr!("stopped: it ran for more than {n} s\n", "dihentikan: berjalan lebih dari {n} detik\n");
        }
        Some(0) => text += &tr!("the program ended before the test did\n", "program berakhir sebelum uji selesai\n"),
        Some(code) if got.stderr.is_empty() => text += &tr!("the program ended with status {code}\n", "program berakhir dengan status {code}\n"),
        Some(_) => {}
    }
    text
}

/// Shows the files in order, each as soon as all its tests have run.
struct Report<'a> {
    suites: &'a [Suite],
    built: &'a [Result<(Runnable, String), String>],
    outcomes: Vec<Vec<Option<Outcome>>>,
    shown: usize,
    verbose: bool,
    targets: bool,
    color: bool,
}

impl Report<'_> {
    fn new<'a>(suites: &'a [Suite], built: &'a [Result<(Runnable, String), String>], verbose: bool, targets: bool) -> Report<'a> {
        let outcomes = suites.iter().map(|s| s.tests.iter().map(|_| None).collect()).collect();
        let color = ui::color(std::io::stdout().is_terminal());
        Report { suites, built, outcomes, shown: 0, verbose, targets, color }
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
            let title = format!("{}{target}", suite.shown);
            match &self.built[self.shown] {
                Err(errors) => ui::out(&format!("{} {title}\n{}", self.tint(31, "✗"), indent(errors, 2))),
                Ok(_) if outcomes.iter().any(Option::is_none) => return,
                Ok((_, warnings)) => {
                    let time: Duration = outcomes.iter().map(|o| if let Some(Outcome::Pass(t)) = o { *t } else { Duration::ZERO }).sum();
                    let failed = outcomes.iter().any(|o| matches!(o, Some(Outcome::Fail(_))));
                    let (n, ms) = (outcomes.len(), time.as_secs_f64() * 1000.0);
                    let sign = if failed { self.tint(31, "✗") } else { self.tint(32, "✓") };
                    let count = if n == 1 { tr!("1 test", "1 uji") } else { tr!("{n} tests", "{n} uji") };
                    let mut text = format!("{sign} {title}  {}\n", self.tint(2, &format!("{count}, {ms:.1} ms")));
                    text += &indent(warnings, 2);
                    for ((_, name), outcome) in suite.tests.iter().zip(outcomes) {
                        match outcome {
                            Some(Outcome::Pass(t)) if self.verbose => {
                                let time = format!("{:.1} ms", t.as_secs_f64() * 1000.0);
                                text += &format!("  {} {name}  {}\n", self.tint(32, "✓"), self.tint(2, &time));
                            }
                            Some(Outcome::Fail(why)) => text += &format!("  {} {name}\n{}", self.tint(31, "✗"), indent(&clip(why), 6)),
                            _ => {}
                        }
                    }
                    ui::out(&text);
                }
            }
            self.shown += 1;
        }
    }

    fn summary(&self, time: Duration) -> i32 {
        let all = self.outcomes.iter().flatten();
        let passed = all.filter(|o| matches!(o, Some(Outcome::Pass(_)))).count();
        let failed = self.outcomes.iter().flatten().count() - passed;
        let broken = self.built.iter().filter(|b| b.is_err()).count();
        let mut parts = vec![tr!("{passed} passed", "{passed} lulus")];
        if failed > 0 {
            parts.push(tr!("{failed} failed", "{failed} gagal"));
        }
        if broken > 0 {
            parts.push(tr!("{broken} files with errors", "{broken} berkas berisi galat"));
        }
        let bad = failed + broken > 0;
        let text = self.tint(if bad { 31 } else { 32 }, &parts.join(", "));
        let ms = time.as_secs_f64() * 1000.0;
        ui::outln(&tr!("\n{text} in {ms:.0} ms", "\n{text} dalam {ms:.0} ms"));
        if bad { EXIT_COMPILE_ERROR } else { 0 }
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
