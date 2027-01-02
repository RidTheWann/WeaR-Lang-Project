//! Runs the test corpus described in `tests/README-v2.md` on every target of this machine.

use crate::args::{split_words, Opts};
use crate::cache;
use crate::front::{EXIT_COMPILE_ERROR, EXIT_USAGE};
use crate::json::Json;
use crate::kilat;
use crate::proc::{self, Captured};
use crate::toolchain;
use crate::ui::{self, tr};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use wear_backend_native::System;

/// Building may have to wait for a loaded machine; the limit only exists to stop endless loops.
const BUILD_LIMIT: Duration = Duration::from_secs(180);
const RUN_LIMIT: u64 = 20;
const MAX_DIFF_LINES: usize = 24;

/// `kilat-windows`: programs for Windows that run with Wine.
const TARGETS: &[&str] = if cfg!(target_os = "linux") {
    &["kilat", "kilat-windows", "native", "native-debug", "js", "wasm"]
} else {
    &["kilat", "native", "native-debug", "js", "wasm"]
};
const NOWHERE: &str = if cfg!(windows) { "NUL" } else { "/dev/null" };
/// `-O0 -g1`: with sanitizers the C compiler needs four times as long to optimize a program as it does otherwise.
const SANITIZE: &str = "-O0 -g1 -fsanitize=address,undefined -fno-omit-frame-pointer -DWR_LIBC_MALLOC";
/// Column of the programs that must be rejected; they do not depend on a target.
const FAIL_COLUMN: &str = "fail";

struct Case {
    /// Path shown in reports, e.g. `run/closures.wr`.
    name: String,
    path: PathBuf,
    must_fail: bool,
}

struct Job<'a> {
    case: &'a Case,
    target: &'static str,
}

enum Outcome {
    /// With the time the program took.
    Pass(Duration),
    Skip(String),
    Fail(String),
}

pub fn selftest(opts: &Opts) -> Result<i32, i32> {
    let usage = |text: String| {
        ui::error(&text);
        EXIT_USAGE
    };
    let mut words = opts.files.iter();
    let mut root = PathBuf::from("tests");
    let mut filters: Vec<&String> = vec![];
    if let Some(first) = words.next() {
        if Path::new(first).exists() { root = PathBuf::from(first) } else { filters.push(first) }
    }
    filters.extend(words);
    let mut cases = find_cases(&root);
    if cases.is_empty() {
        let shown = root.display();
        return Err(usage(tr!("no tests found in {shown}", "tidak ada uji di {shown}")));
    }
    cases.retain(|c| filters.iter().all(|f| c.name.contains(f.as_str())));
    if cases.is_empty() {
        return Err(usage(tr!("no test matches the filter", "tidak ada uji yang cocok dengan saringan")));
    }

    if let Some(spec) = &opts.shard {
        cases = shard(cases, spec).map_err(usage)?;
    }

    let targets = match &opts.target {
        None => {
            let (found, missing): (Vec<_>, Vec<_>) = TARGETS.iter().map(|t| (*t, probe(t))).partition(|p| p.1.is_ok());
            for (target, reason) in missing {
                let reason = reason.err().unwrap_or_default();
                ui::note(&tr!("target {target} is not tested: {reason}", "target {target} tidak diuji: {reason}"));
            }
            found.into_iter().map(|p| p.0).collect()
        }
        Some(list) => {
            let mut chosen = vec![];
            for name in list.split(',') {
                let Some(target) = TARGETS.iter().find(|t| **t == name) else {
                    return Err(usage(tr!("unknown test target '{name}'", "target uji '{name}' tidak dikenal")));
                };
                probe(target).map_err(|reason| usage(format!("{target}: {reason}")))?;
                chosen.push(*target);
            }
            chosen
        }
    };

    let jobs: Vec<Job> = cases
        .iter()
        .flat_map(|case| {
            let list = if case.must_fail { &[FAIL_COLUMN][..] } else { &targets[..] };
            list.iter().map(move |target| Job { case, target })
        })
        .collect();
    let limit = Duration::from_secs(opts.timeout.unwrap_or(RUN_LIMIT));
    let start = Instant::now();
    let mut results = run_all(&jobs, limit);
    try_again(&jobs, &mut results, limit);
    report(&jobs, &results, &targets, start.elapsed(), opts.verbose);
    let failed = results.iter().any(|r| matches!(r, Outcome::Fail(_)));
    if failed { Err(EXIT_COMPILE_ERROR) } else { Ok(0) }
}

/// Distribute sorted cases round-robin, before expanding targets. Keep helper files in place.
fn shard(cases: Vec<Case>, spec: &str) -> Result<Vec<Case>, String> {
    let count = cases.len();
    let pair = spec.split_once('/').and_then(|(k, n)| Some((k.parse::<usize>().ok()?, n.parse::<usize>().ok()?)));
    match pair {
        Some((k, n)) if k > 0 && k <= n && n <= count => Ok(cases.into_iter().skip(k - 1).step_by(n).collect()),
        _ => Err(tr!(
            "--shard: expected K/N with 1 <= K <= N <= {count} (matching tests), got '{spec}'",
            "--shard: gunakan K/N dengan 1 <= K <= N <= {count} (uji yang cocok), bukan '{spec}'"
        )),
    }
}

/// Programs below `root`: a directory with `run`, `fail` and `v1`, any other directory, or one file.
fn find_cases(root: &Path) -> Vec<Case> {
    let mut cases = vec![];
    let mut add_dir = |dir: &Path, prefix: &str| {
        let Ok(entries) = std::fs::read_dir(dir) else { return };
        for path in entries.flatten().map(|e| e.path()) {
            // A file without expected output is a helper module of another test.
            let must_fail = prefix.starts_with("fail");
            let is_case = path.extension().is_some_and(|e| e == "wr") && (must_fail || path.with_extension("out").exists());
            if is_case {
                let file = path.file_name().unwrap_or_default().to_string_lossy();
                cases.push(Case { name: format!("{prefix}{file}"), path: path.clone(), must_fail });
            }
        }
    };
    if root.is_file() {
        let must_fail = root.parent().and_then(Path::file_name).is_some_and(|d| d == "fail");
        return vec![Case { name: root.display().to_string(), path: root.to_path_buf(), must_fail }];
    }
    let known = ["run", "v1", "fail"];
    if known.iter().any(|d| root.join(d).is_dir()) {
        for dir in known {
            add_dir(&root.join(dir), &format!("{dir}/"));
        }
    } else {
        let name = root.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        add_dir(root, &format!("{name}/"));
    }
    cases.sort_by(|a, b| a.name.cmp(&b.name));
    cases
}

/// Whether this machine can test `target`; the error says what is missing.
fn probe(target: &str) -> Result<(), String> {
    let no_cc = || tr!("no C compiler", "tidak ada kompiler C");
    let no_js = || tr!("no JavaScript engine", "tidak ada mesin JavaScript");
    match target {
        "kilat" if System::HOST.is_some_and(kilat::works) => Ok(()),
        "kilat" => Err(tr!("only on Linux and Windows with x86-64", "hanya di Linux dan Windows dengan x86-64")),
        "kilat-windows" if !kilat::works(System::Windows) => {
            Err(tr!("this compiler cannot make programs for Windows", "kompiler ini tidak bisa membuat program untuk Windows"))
        }
        "kilat-windows" => match toolchain::find_program("wine") {
            Some(_) => Ok(()),
            None => Err(tr!("Wine is not installed", "Wine tidak terpasang")),
        },
        "native" => toolchain::native_cc(None).map(drop).ok_or_else(no_cc),
        "js" => toolchain::js_engine().map(drop).ok_or_else(no_js),
        "wasm" => {
            toolchain::js_engine().ok_or_else(no_js)?;
            let cc = toolchain::wasm_cc(None).ok_or_else(|| tr!("no clang for wasm", "tidak ada clang untuk wasm"))?;
            let mut cmd = cc.command();
            cmd.args(["-nostdlib", "-Wl,--no-entry", "-x", "c", "-", "-o", NOWHERE]);
            try_compile(cmd, "int wr;")
        }
        _ => {
            // Sanitizers need their runtime library, which is often packaged separately.
            let cc = toolchain::native_cc(None).ok_or_else(no_cc)?;
            let mut cmd = cc.command();
            cmd.args(split_words(SANITIZE)).args(["-x", "c", "-", "-o", NOWHERE]);
            try_compile(cmd, "int main(void) { return 0; }")
        }
    }
}

fn try_compile(cmd: Command, source: &str) -> Result<(), String> {
    match proc::capture(cmd, source.as_bytes(), BUILD_LIMIT) {
        Ok(got) if got.code == Some(0) => Ok(()),
        Ok(got) => Err(got.err().lines().next().unwrap_or("compiler failed").to_string()),
        Err(e) => Err(e.to_string()),
    }
}

fn run_all(jobs: &[Job], limit: Duration) -> Vec<Outcome> {
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get()).min(jobs.len());
    let next = AtomicUsize::new(0);
    let results: Vec<Mutex<Option<Outcome>>> = jobs.iter().map(|_| Mutex::new(None)).collect();
    std::thread::scope(|scope| {
        for _ in 0..threads {
            scope.spawn(|| loop {
                let i = next.fetch_add(1, Ordering::Relaxed);
                let Some(job) = jobs.get(i) else { break };
                let outcome = run_job(job, i, limit).unwrap_or_else(Outcome::Fail);
                if let Outcome::Fail(details) = &outcome {
                    let (name, target) = (&job.case.name, job.target);
                    let details: String = details.lines().map(|l| format!("    {l}\n")).collect();
                    ui::out(&format!("FAIL {name} [{target}]\n{details}"));
                }
                if let Ok(mut slot) = results[i].lock() {
                    *slot = Some(outcome);
                }
            });
        }
    });
    let lost = || Outcome::Fail("the test thread panicked".into());
    results.into_iter().map(|r| r.into_inner().ok().flatten().unwrap_or_else(lost)).collect()
}

/// Tests that have to do with time may fail because the computer was busy with the others: they run once more, one by one.
fn try_again(jobs: &[Job], results: &mut [Outcome], limit: Duration) {
    for (i, (job, result)) in jobs.iter().zip(results).enumerate() {
        let Outcome::Fail(text) = &result else { continue };
        let timed = |s: String| ["asyncio", "sleep", "timeout"].iter().any(|w| s.contains(w));
        if !(text.contains("(time limit)") || text.contains("killed after") || std::fs::read_to_string(&job.case.path).is_ok_and(timed)) {
            continue;
        }
        if let Ok(pass @ Outcome::Pass(_)) = run_job(job, i, limit) {
            let (name, target) = (&job.case.name, job.target);
            ui::outln(&tr!("PASS {name} [{target}] when it runs alone", "LULUS {name} [{target}] jika berjalan sendiri"));
            *result = pass;
        }
    }
}

/// A failure is returned through either variant; `Err` is for `?`.
fn run_job(job: &Job, index: usize, limit: Duration) -> Result<Outcome, String> {
    let case = job.case;
    if case.must_fail {
        return check_rejected(case);
    }
    let side = |ext: &str| std::fs::read(case.path.with_extension(ext)).ok();
    let side_text = |ext: &str| side(ext).map(|b| normalise(&b));
    let wine = job.target == "kilat-windows";
    let system = if wine { "windows" } else { std::env::consts::OS };
    if let Some(reason) = side_text("skip").and_then(|text| skip_reason(&text, job.target, system)) {
        return Ok(Outcome::Skip(reason));
    }
    let (target, flags): (&str, &[&str]) = match job.target {
        // Programs with C code of their own go to the C compiler here, too.
        "kilat" => ("native", &[]),
        "native-debug" => ("native", &["--debug", "--cflags", SANITIZE]),
        other => (other, &["--release"]),
    };
    // Every run gets its own directory, so that tests that write files do not meet each other.
    let dir = std::env::temp_dir().join(format!("wear-test-{}-{index}", std::process::id()));
    let exe = dir.with_extension("exe");
    let mut cmd = this_program()?;
    if wine {
        cmd.args(["build", "--quiet", "--msg", "en", "--target", "windows", "-o"]).arg(&exe).arg(&case.path);
    } else {
        cmd.args(["run", "--no-run", "--msg", "en", "--target", target]).args(flags).arg(&case.path);
    }
    let built = proc::capture(cmd, b"", BUILD_LIMIT).map_err(|e| e.to_string())?;
    if built.code != Some(0) {
        let code = built.code.map_or("time limit".to_string(), |c| format!("status {c}"));
        return Err(format!("did not compile ({code})\n{}", clip(&built.err(), 40)));
    }
    let program = PathBuf::from(built.out().trim_end_matches(['\n', '\r']));
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let mut cmd = if wine {
        let mut cmd = Command::new("wine");
        // Wine reads arguments and names of files in the encoding of the locale.
        cmd.arg(&exe).env("WINEDEBUG", "-all").env("LC_ALL", "C.UTF-8");
        cmd
    } else if program.extension().is_some_and(|e| e == "mjs") {
        toolchain::js_engine().ok_or("no JavaScript engine")?.command(&program)
    } else {
        Command::new(&program)
    };
    if let Some(args) = side_text("args") {
        cmd.args(args.lines());
    }
    let expected_code: i32 = match side_text("code") {
        Some(text) => text.trim().parse().map_err(|_| "bad .code file")?,
        None => 0,
    };
    cmd.current_dir(&dir);
    // A panic or `exit` ends the program with live objects; those are not leaks.
    let leaks = if expected_code == 0 && cfg!(target_os = "linux") { 1 } else { 0 };
    cmd.env("ASAN_OPTIONS", format!("detect_leaks={leaks}:exitcode=99"));
    cmd.env("UBSAN_OPTIONS", "halt_on_error=1:exitcode=99:print_stacktrace=1");
    let input = side("in").unwrap_or_default();
    let got = if wine { proc::capture_in_files(cmd, &input, limit, &dir) } else { proc::capture(cmd, &input, limit) };
    let got = got.map_err(|e| e.to_string());
    let _ = std::fs::remove_dir_all(&dir);
    if wine {
        let _ = std::fs::remove_file(&exe);
    }
    let got = got?;
    // `name.windows.out`: what differs on this system.
    let expected = side_text(&format!("{system}.out")).or_else(|| side_text("out")).unwrap_or_default();
    judge(&got, expected_code, &expected, side_text("err").as_deref(), limit)?;
    Ok(Outcome::Pass(got.elapsed))
}

fn judge(got: &Captured, code: i32, out: &str, err: Option<&str>, limit: Duration) -> Result<(), String> {
    let mut problems = vec![];
    let stderr = got.err();
    match got.code {
        None => problems.push(format!("killed after {} s", limit.as_secs())),
        Some(c) if c != code => problems.push(format!("exit status {c}, expected {code}")),
        _ => {}
    }
    let stdout = normalise(&got.stdout);
    if stdout != out {
        problems.push(format!("wrong output (- expected, + actual)\n{}", diff(out, &stdout)));
    }
    for line in err.unwrap_or_default().lines().filter(|l| !l.trim().is_empty()) {
        if !stderr.lines().any(|l| l.contains(line.trim_end())) {
            problems.push(format!("stderr lacks: {line}"));
        }
    }
    // Printed by debug builds; the program itself still succeeds.
    let expects_leak = err.is_some_and(|e| e.contains("leak:"));
    if stderr.lines().any(|l| l.starts_with("leak:")) && !expects_leak {
        problems.push("memory leak".into());
    }
    if problems.is_empty() {
        return Ok(());
    }
    if !stderr.trim().is_empty() {
        problems.push(format!("stderr:\n{}", clip(&stderr, 30)));
    }
    Err(problems.join("\n"))
}

/// Checks that the compiler reports every `# error: text` and `# warning: text` on its line. A file that begins with
/// `# strict` is compiled with `--strict`.
fn check_rejected(case: &Case) -> Result<Outcome, String> {
    let source = std::fs::read(&case.path).map_err(|e| e.to_string())?;
    let source = normalise(&source);
    let mut cmd = this_program()?;
    cmd.args(["check", "--json", "--msg", "en"]);
    if source.starts_with("# strict") {
        cmd.arg("--strict");
    }
    cmd.arg(&case.path);
    let got = proc::capture(cmd, b"", BUILD_LIMIT).map_err(|e| e.to_string())?;
    match got.code {
        Some(EXIT_COMPILE_ERROR) => {}
        Some(0) => return Err("compiled, but must be rejected".into()),
        code => return Err(format!("the compiler failed: status {code:?}\n{}", clip(&got.err(), 30))),
    }
    let json = Json::parse(&got.out()).map_err(|e| format!("check --json printed bad JSON: {e}"))?;
    let shown = case.path.to_string_lossy();
    let (mut reported, mut warned) = (vec![], vec![]);
    for diag in json.get("diagnostics").map(Json::as_arr).unwrap_or_default() {
        let text = |key: &str| diag.get(key).and_then(Json::as_str).unwrap_or_default().to_string();
        if text("en").trim().is_empty() || text("id").trim().is_empty() {
            return Err(format!("a message lacks one of its two languages: {diag}"));
        }
        let list = if text("severity") == "error" { &mut reported } else { &mut warned };
        list.push((text("file") == shown, diag.get("line").and_then(Json::as_usize).unwrap_or(0), text("en")));
    }
    for (kind, found) in [("error", &reported), ("warning", &warned)] {
        let list = found.iter().map(|(_, line, text)| format!("  line {line}: {text}")).collect::<Vec<_>>().join("\n");
        for (line, text) in expected(&source, kind) {
            if !found.iter().any(|(here, l, message)| *here && *l == line && message.contains(&text)) {
                return Err(format!("line {line}: expected {kind} \"{text}\", got:\n{list}"));
            }
        }
    }
    if reported.is_empty() {
        return Err("rejected without an error message".into());
    }
    Ok(Outcome::Pass(got.elapsed))
}

/// The lines with `# error: text` or `# warning: text`.
fn expected(source: &str, kind: &str) -> Vec<(usize, String)> {
    let marker = |line: &str| {
        [format!("# {kind}:"), format!("// {kind}:")].iter().find_map(|m| line.find(m).map(|at| line[at + m.len()..].trim().to_string()))
    };
    source.lines().enumerate().filter_map(|(i, line)| Some((i + 1, marker(line)?))).collect()
}

/// `.skip` lines name targets, then give the reason: `js wasm: needs a real file system`. The name of a system
/// limits the line to it: `windows: needs sh`, `windows js: ...`.
fn skip_reason(text: &str, target: &str, system: &str) -> Option<String> {
    text.lines().find_map(|line| {
        let mut rest = line.trim();
        let (mut names, mut systems) = (vec![], vec![]);
        loop {
            let end = rest.find([' ', ',', ':', '\t']).unwrap_or(rest.len());
            match &rest[..end] {
                word if word == "all" || TARGETS.contains(&word) => names.push(word),
                word @ ("windows" | "macos" | "linux") => systems.push(word),
                _ => break,
            }
            rest = rest[end..].trim_start_matches([' ', ',', ':', '\t']);
        }
        let here = systems.contains(&system) || (systems.is_empty() && !names.is_empty());
        // What native programs cannot do does not depend on who makes them.
        let same = |name| name == target || name == "all" || target.starts_with("kilat") && matches!(name, "native" | "kilat");
        let meant = names.is_empty() || names.iter().any(|n| same(n));
        (here && meant).then(|| rest.trim_start_matches(['-', ' ']).to_string())
    })
}

fn this_program() -> Result<Command, String> {
    let mut cmd = std::env::current_exe().map(Command::new).map_err(|e| e.to_string())?;
    cmd.env("WEAR_VERIFY", "1");
    // The many programs of the tests must not push the user's programs out of the cache.
    if let Some(dir) = cache::dir() {
        cmd.env("XDG_CACHE_HOME", dir.join("selftest"));
    }
    Ok(cmd)
}

fn normalise(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).replace("\r\n", "\n")
}

fn clip(text: &str, lines: usize) -> String {
    let all: Vec<&str> = text.trim_end().lines().collect();
    let mut out = all[..all.len().min(lines)].join("\n");
    if all.len() > lines {
        out += &format!("\n... {} more lines", all.len() - lines);
    }
    out
}

/// Line difference around the first mismatches.
fn diff(expected: &str, actual: &str) -> String {
    let (a, b): (Vec<&str>, Vec<&str>) = (expected.lines().collect(), actual.lines().collect());
    let same_start = a.iter().zip(&b).take_while(|(x, y)| x == y).count();
    let same_end =
        a[same_start..].iter().rev().zip(b[same_start..].iter().rev()).take_while(|(x, y)| x == y).count();
    let mut out = vec![];
    for line in &a[same_start.saturating_sub(2)..same_start] {
        out.push(format!("  {line}"));
    }
    out.push(format!("@@ line {} @@", same_start + 1));
    // The middle parts, aligned by their longest common subsequence.
    let a = &a[same_start..a.len() - same_end];
    let b = &b[same_start..b.len() - same_end];
    let (a, b) = (&a[..a.len().min(300)], &b[..b.len().min(300)]);
    let mut lcs = vec![vec![0u32; b.len() + 1]; a.len() + 1];
    for i in (0..a.len()).rev() {
        for j in (0..b.len()).rev() {
            lcs[i][j] = if a[i] == b[j] { lcs[i + 1][j + 1] + 1 } else { lcs[i + 1][j].max(lcs[i][j + 1]) };
        }
    }
    let (mut i, mut j) = (0, 0);
    while i < a.len() || j < b.len() {
        if i < a.len() && j < b.len() && a[i] == b[j] {
            out.push(format!("  {}", a[i]));
            (i, j) = (i + 1, j + 1);
        } else if j == b.len() || (i < a.len() && lcs[i + 1][j] >= lcs[i][j + 1]) {
            out.push(format!("- {}", a[i]));
            i += 1;
        } else {
            out.push(format!("+ {}", b[j]));
            j += 1;
        }
    }
    if a.is_empty() && b.is_empty() {
        out.push("  (only the line end at the end of the output differs)".into());
    }
    clip(&out.join("\n"), MAX_DIFF_LINES)
}

fn report(jobs: &[Job], results: &[Outcome], targets: &[&'static str], elapsed: Duration, verbose: bool) {
    if verbose {
        for (job, result) in jobs.iter().zip(results) {
            let (name, target) = (&job.case.name, job.target);
            match result {
                Outcome::Pass(time) => ui::outln(&format!("ok   {name} [{target}] {time:.1?}")),
                Outcome::Skip(reason) => ui::outln(&format!("skip {name} [{target}] {reason}")),
                Outcome::Fail(_) => {}
            }
        }
    }
    let [target, passed, failed, skipped] =
        [tr!("target", "target"), tr!("passed", "lulus"), tr!("failed", "gagal"), tr!("skipped", "dilewati")];
    ui::outln(&format!("\n{target:<14}{passed:>9}{failed:>9}{skipped:>10}"));
    let mut failures = 0;
    for column in targets.iter().chain([&FAIL_COLUMN]) {
        let mut counts = [0usize; 3];
        for (_, result) in jobs.iter().zip(results).filter(|(job, _)| job.target == *column) {
            counts[match result {
                Outcome::Pass(_) => 0,
                Outcome::Fail(_) => 1,
                Outcome::Skip(_) => 2,
            }] += 1;
        }
        failures += counts[1];
        if counts != [0; 3] {
            ui::outln(&format!("{column:<14}{:>9}{:>9}{:>10}", counts[0], counts[1], counts[2]));
        }
    }
    let seconds = elapsed.as_secs_f64();
    ui::outln(&match failures {
        0 => tr!("\nall tests passed in {seconds:.1} s", "\nsemua uji lulus dalam {seconds:.1} s"),
        n => tr!("\n{n} failures in {seconds:.1} s", "\n{n} kegagalan dalam {seconds:.1} s"),
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skip_files() {
        let text = "js, wasm: no 64-bit integers\nnative-debug overflow panics there\n";
        assert_eq!(skip_reason(text, "js", "linux").as_deref(), Some("no 64-bit integers"));
        assert_eq!(skip_reason(text, "wasm", "linux").as_deref(), Some("no 64-bit integers"));
        assert_eq!(skip_reason(text, "native-debug", "linux").as_deref(), Some("overflow panics there"));
        assert_eq!(skip_reason("native: no window\n", "kilat", "linux").as_deref(), Some("no window"));
        assert_eq!(skip_reason("windows: no fork\n", "kilat-windows", "windows").as_deref(), Some("no fork"));
        assert_eq!(skip_reason(text, "native", "linux"), None);
        assert_eq!(skip_reason("all\n", "native", "linux").as_deref(), Some(""));
        assert_eq!(skip_reason("windows: needs sh", "js", "windows").as_deref(), Some("needs sh"));
        assert_eq!(skip_reason("windows: needs sh", "js", "linux"), None);
        assert_eq!(skip_reason("windows js: why", "native", "windows"), None);
    }

    #[test]
    fn error_markers() {
        let source = "x = 1  # warning: w\ny = z  # error: `z` is not defined\n// error: abc\n";
        assert_eq!(expected(source, "error"), [(2, "`z` is not defined".to_string()), (3, "abc".to_string())]);
        assert_eq!(expected(source, "warning"), [(1, "w".to_string())]);
    }

    #[test]
    fn diffs_show_the_mismatch() {
        let d = diff("a\nb\nc\nd\n", "a\nb\nx\nd\n");
        assert_eq!(d, "  a\n  b\n@@ line 3 @@\n- c\n+ x");
        assert!(diff("a\n", "a").contains("line end"));
        assert_eq!(diff("", "a\n"), "@@ line 1 @@\n+ a");
    }

    #[test]
    fn verdicts() {
        let got = |code, out: &str, err: &str| Captured {
            code,
            stdout: out.into(),
            stderr: err.into(),
            elapsed: Duration::ZERO,
        };
        let limit = Duration::from_secs(20);
        assert!(judge(&got(Some(0), "a\r\n", ""), 0, "a\n", None, limit).is_ok());
        assert!(judge(&got(Some(101), "", "panic: x\n  at a.wr:1"), 101, "", Some("panic: x\n"), limit).is_ok());
        for (g, code, err) in [
            (got(Some(1), "", ""), 0, None),
            (got(None, "", ""), 0, None),
            (got(Some(0), "x", ""), 0, None),
            (got(Some(0), "", "leak: 1 objects still alive"), 0, None),
            (got(Some(1), "", "error: a"), 1, Some("error: b")),
        ] {
            assert!(judge(&g, code, "", err, limit).is_err());
        }
    }
}
