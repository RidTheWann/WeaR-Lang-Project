//! Compiles snippets and the test corpus; every program also passes through the IR verifier.

use crate::{compile, Home, Loader, Options, Target, Tests};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;
use wear_ir::{FuncId, Program};
use wear_syntax::diag::Diag;
use wear_syntax::source::SourceMap;

struct Files(Vec<(&'static str, &'static str)>);

impl Loader for Files {
    fn load(&self, path: &str) -> Option<String> {
        self.0.iter().find(|f| f.0 == path).map(|f| f.1.to_string())
    }
}

/// Reads real files below the root of the repository.
struct Disk;

impl Loader for Disk {
    fn load(&self, path: &str) -> Option<String> {
        std::fs::read_to_string(root().join(path)).ok()
    }
}

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// Severity, line and English texts of a message.
struct Message {
    error: bool,
    file: String,
    line: usize,
    text: String,
    help: String,
}

fn messages(map: &SourceMap, diags: &[Diag]) -> Vec<Message> {
    diags
        .iter()
        .map(|d| {
            assert!(!d.msg.en.trim().is_empty() && !d.msg.id.trim().is_empty(), "a message lacks one language: {}", d.msg.en);
            Message {
                error: d.is_error(),
                file: map.file(d.span.file).path.clone(),
                line: map.line_col(d.span.file, d.span.lo).0 as usize,
                text: d.msg.en.clone(),
                help: d.help.as_ref().map(|h| h.en.clone()).unwrap_or_default(),
            }
        })
        .collect()
}

fn run(path: &str, text: &str, loader: &dyn Loader, target: Target) -> (Option<Program>, Vec<Message>) {
    let mut map = SourceMap::default();
    let main = map.add(path, text);
    // The runner gives the programs that must not compile to `wear check`.
    let tests = if path.starts_with("tests/fail/") { Tests::Check } else { Tests::LeaveOut };
    let options = Options { target, dialect: None, strict: text.starts_with("# strict"), tests };
    match compile(&mut map, main, loader, &options) {
        Ok(out) => {
            if let Err(e) = wear_ir::verify::verify(&out.program) {
                panic!("{path}: inconsistent code:\n{}\n{}", e.join("\n"), out.program.dump());
            }
            (Some(out.program), messages(&map, &out.warnings))
        }
        Err(diags) => (None, messages(&map, &diags)),
    }
}

fn check(src: &str) -> (Option<Program>, Vec<Message>) {
    run("t.wr", src, &Files(vec![]), Target::Native)
}

fn good(src: &str) -> Program {
    let (p, ms) = check(src);
    let shown: Vec<String> = ms.iter().filter(|m| m.error).map(|m| format!("{}: {}", m.line, m.text)).collect();
    p.unwrap_or_else(|| panic!("{}\n{src}", shown.join("\n")))
}

/// The code of the functions the program declares itself, without the numbers in names.
fn dump(src: &str) -> String {
    let p = good(src);
    let mut out = String::new();
    for (i, f) in p.funcs.iter().enumerate() {
        if f.name != "main" && f.name != "prelude" && f.name != "__uncaught" {
            out.push_str(&p.dump_func(FuncId(i as u32)));
        }
    }
    let mut short = String::new();
    let mut rest = out.as_str();
    // `add_5(` becomes `add(`.
    while let Some(i) = rest.find('_') {
        let digits = rest[i + 1..].bytes().take_while(u8::is_ascii_digit).count();
        let end = i + 1 + digits;
        let ends = !rest[end..].starts_with(|c: char| c.is_alphanumeric() || c == '_');
        if digits > 0 && ends && i > 0 {
            short.push_str(&rest[..i]);
        } else {
            short.push_str(&rest[..end]);
        }
        rest = &rest[end..];
    }
    short + rest
}

/// `line: text` of every error.
fn errors(src: &str) -> Vec<String> {
    let (p, ms) = check(src);
    assert!(p.is_none(), "must be rejected:\n{src}");
    ms.iter().filter(|m| m.error).map(|m| format!("{}: {}", m.line, m.text)).collect()
}

fn warnings(src: &str) -> Vec<String> {
    good(src);
    check(src).1.iter().map(|m| format!("{}: {}", m.line, m.text)).collect()
}

#[track_caller]
fn rejects(src: &str, wants: &[&str]) {
    let got = errors(src);
    let ok = got.len() == wants.len() && got.iter().zip(wants).all(|(g, w)| g.contains(w));
    assert!(ok, "expected {wants:#?}\ngot {got:#?}\n{src}");
}

/// The help of the first message contains `want`.
#[track_caller]
fn helps(src: &str, want: &str) {
    let ms = check(src).1;
    let got = ms.first().map_or("", |m| &m.help);
    assert!(got.contains(want), "expected `{want}`, got `{got}`\n{src}");
}

#[track_caller]
fn has(src: &str, wants: &[&str]) {
    let d = dump(src);
    for w in wants {
        assert!(d.contains(w), "`{w}` is missing in\n{d}");
    }
}

#[track_caller]
fn lacks(src: &str, bad: &[&str]) {
    let d = dump(src);
    for b in bad {
        assert!(!d.contains(b), "`{b}` must not appear in\n{d}");
    }
}

// --------------------------------------------------------------------- corpus

fn programs(dir: &str) -> Vec<String> {
    let mut out = vec![];
    let mut todo = vec![dir.to_string()];
    while let Some(d) = todo.pop() {
        let Ok(entries) = std::fs::read_dir(root().join(&d)) else { continue };
        for e in entries.flatten() {
            let name = e.file_name().to_string_lossy().to_string();
            let path = if d.is_empty() { name.clone() } else { format!("{d}/{name}") };
            if e.path().is_dir() && !d.is_empty() {
                todo.push(path);
            } else if name.ends_with(".wr") {
                out.push(path);
            }
        }
    }
    out.sort();
    out
}

fn compile_file(path: &str, target: Target) -> (Option<Program>, Vec<Message>) {
    let text = std::fs::read(root().join(path)).unwrap_or_default();
    run(path, &String::from_utf8_lossy(&text), &Disk, target)
}

/// Every program compiles for every target. The threads take the programs one after the other.
fn all_compile(dirs: &[&str], targets: &[Target], at_least: usize) {
    let library = |p: &str| p.starts_with("tests/run/") && p.matches('/').count() > 2;
    let paths: Vec<String> = dirs.iter().flat_map(|d| programs(d)).filter(|p| !library(p)).collect();
    assert!(paths.len() >= at_least, "only {} programs found in {dirs:?}", paths.len());
    let next = AtomicUsize::new(0);
    let bad = Mutex::new(vec![]);
    let work = || {
        while let Some(path) = paths.get(next.fetch_add(1, Ordering::Relaxed)) {
            for t in targets {
                if let Some(e) = fails_to_compile(path, *t) {
                    bad.lock().unwrap().push(e);
                }
            }
        }
    };
    std::thread::scope(|s| {
        for _ in 0..std::thread::available_parallelism().map_or(1, |n| n.get()) {
            s.spawn(work);
        }
    });
    let bad = bad.into_inner().unwrap();
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

fn fails_to_compile(path: &str, t: Target) -> Option<String> {
    // Programs for the browser use functions that only exist there.
    if t != Target::Js && path.contains("/web/") {
        return None;
    }
    // So do those that the test runner skips on every native system, see `skip_reason` there.
    let skip = std::fs::read_to_string(root().join(path.replace(".wr", ".skip"))).unwrap_or_default();
    if t == Target::Native && skip.lines().any(|l| l.starts_with("native ")) {
        return None;
    }
    let (p, ms) = compile_file(path, t);
    if p.is_some() {
        return None;
    }
    let first = ms.iter().find(|m| m.error).map(|m| format!("{}:{}: {}", m.file, m.line, m.text));
    Some(format!("{path} ({t:?}): {}", first.unwrap_or_default()))
}

#[test]
fn corpus_compiles() {
    all_compile(&["tests/run"], &[Target::Native, Target::Js], 100);
}

#[test]
fn version_1_programs_compile() {
    // The files in the root include `compiler.wr`, the self-hosted compiler of version 1.
    assert!(programs("").iter().any(|p| p == "compiler.wr"));
    all_compile(&["tests/v1", ""], &[Target::Native, Target::Js, Target::Wasm], 5);
}

#[test]
fn examples_compile() {
    all_compile(&["examples"], &[Target::Native, Target::Js], 1);
}

#[test]
fn rejected_programs() {
    let mut bad = vec![];
    let files = programs("tests/fail");
    assert!(files.len() > 30);
    for path in files.iter().filter(|p| p.matches('/').count() == 2) {
        let text = String::from_utf8_lossy(&std::fs::read(root().join(path)).unwrap_or_default()).to_string();
        let (p, ms) = compile_file(path, Target::Native);
        if p.is_some() {
            bad.push(format!("{path}: compiled"));
        }
        for (i, l) in text.lines().enumerate() {
            let Some((_, want)) = l.split_once("# error:") else { continue };
            let want = want.trim();
            if !ms.iter().any(|m| m.error && m.file == *path && m.line == i + 1 && m.text.contains(want)) {
                let got: Vec<String> = ms.iter().map(|m| format!("  {}: {}", m.line, m.text)).collect();
                bad.push(format!("{path}:{}: expected `{want}`, got\n{}", i + 1, got.join("\n")));
            }
        }
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

#[test]
fn library_is_complete() {
    let mut names: Vec<String> = programs("std").iter().map(|p| p[4..p.len() - 3].to_string()).collect();
    let mut known: Vec<String> = crate::modules::std_module_names().map(|n| n.to_string()).collect();
    names.retain(|n| n != "prelude");
    known.retain(|n| n != "prelude");
    known.sort();
    // The modules with a `_` are for the library itself: in the table, but not for programs.
    let (hidden, names): (Vec<String>, Vec<String>) = names.into_iter().partition(|n| n.starts_with('_'));
    assert_eq!(names, known, "every file in std must be in the table of modules");
    for n in &hidden {
        assert!(crate::modules::std_source(n).is_some(), "{n} must be in the table of modules");
        rejects(&format!("import {n}"), &[&format!("module `{n}` not found")]);
    }
    for n in &known {
        for t in [Target::Native, Target::Js, Target::Wasm] {
            let (p, ms) = run("t.wr", &format!("import {}\n", n.replace('/', ".")), &Files(vec![]), t);
            let texts: Vec<&String> = ms.iter().map(|m| &m.text).collect();
            let p = p.unwrap_or_else(|| panic!("{n} ({t:?}): {texts:?}"));
            // It may import others.
            assert!(p.std_modules.contains(n), "{n}: {:?}", p.std_modules);
        }
    }
}

// ----------------------------------------------------------------- code shape

#[test]
fn instances_per_type() {
    let d = dump("def add(a, b): return a + b\nprint(add(1, 2), add(\"x\", \"y\"), add(1, 2.5))");
    assert!(d.contains("fn add_int_int(a: int, b: int) -> int\n  return (a + b)"), "{d}");
    assert!(d.contains("fn add_str_str(a: str, b: str) -> str\n  return str_concat(a, b)"), "{d}");
    assert!(d.contains("fn add_int_float(a: int, b: float) -> float\n  return (float(a) + b)"), "{d}");
}

#[test]
fn literals_become_floats() {
    has("x = 0\nx += 0.5\nprint(x)", &["let x: float = 0.0", "x += 0.5"]);
    has("xs = [1, 2.5]\nprint(xs)", &["list[float] = [1.0, 2.5]"]);
    has("def f():\n    best = 0\n    for v in [1.5, 2.5]:\n        if v > best: best = v\n    return best\nprint(f())", &["let best: float = 0.0"]);
    rejects("n: int = 3\nn = 2.5", &["2: "]);
}

#[test]
fn ranges_are_counted_loops() {
    has("for i in range(10): print(i)", &["for i in 0..10 by 1"]);
    has("n = 5\nfor i in range(n, 0, -1): print(i)", &["for i in n..0 by -1"]);
    lacks("t = 0\nfor i, x in enumerate([1, 2]): t += i * x\nprint(t)", &["enumerate", "(int, int)"]);
    lacks("t = 0\nfor a, b in zip([1, 2], [3, 4]): t += a * b\nprint(t)", &["zip", "(int, int)"]);
    // A generator that never leaves the function: neither a list nor an object.
    has("print(sum(x * x for x in range(9)))", &["self.i < 9", "let it: generator generator = generator generator(0, 0)"]);
    lacks("print(sum(x * x for x in range(9)))", &["list_push", "new generator"]);
    // Neither when two loops share it: the first element, then the others.
    lacks("print(max(x * x for x in range(9)), min((x for x in range(9)), default=1))", &["list_push", "new generator"]);
    lacks("def f():\n    g = (x * x for x in range(9))\n    for a in g: break\n    for b in g: print(b)\nf()", &["new generator"]);
}

#[test]
fn text_is_joined_once() {
    has("a = \"x\"\nn = 3\nprint((a + \"-\" + n + \"!\").upper())", &["str_concat(a, \"-\", int_to_str(n), \"!\")"]);
    has("a = \"x\"\nprint(f\"{a}{1 + 1} {true}\".upper())", &["str_concat(a, \"2 true\")"]);
    has("n = 3\nprint(\"n\", n, f\"{n}!\")", &["print(\"n \", n, \" \", n, \"!\\n\")"]);
    has("s = \"\"\nfor i in range(3): s += \"a\" + i\nprint(s)", &["s ++= str_concat(\"a\", int_to_str(i))"]);
}

#[test]
fn evaluation_order_and_places() {
    // `print` makes the texts when all arguments are there.
    has("xs = [1]\nprint(xs, xs.pop())", &["let p.0: list[int] = xs", "print(list_int_repr(p.0)"]);
    has("xs = [1]\nprint(xs, xs[0] + 1)", &["let p.0: str = list_int_repr(xs)"]);
    // The right side runs first, with a temporary only where the order could be noticed.
    has("def f(xs: list[int]) -> int: return xs.pop()\nxs = [0, 1]\nxs[len(xs)] = f(xs)", &["let v: int = f("]);
    lacks("def f(x: int) -> int: return x * 2\nxs = [0, 1]\nxs[len(xs) - 1] = f(3)", &["let v: "]);
    // The old value must be read before the call can change it.
    has(
        "g = 1\ndef f() -> int:\n    global g\n    g = 10\n    return 1\ng += f()\nprint(g)",
        &["let old: int = @g"],
    );
    has("i = 3\ndef show(): print(i)\ni **= 2\nshow()", &["let old: int = @i", "@i = (old * old)"]);
}

#[test]
fn closures() {
    has("def f():\n    n = 0\n    def inc():\n        n += 1\n        return n\n    return inc\nprint(f()())", &["let box n: int = 0", "closure inc[n]"]);
    // Never changed after the capture: no cell is needed.
    lacks("def f(n: int): return (x: int) => x + n\nprint(f(1)(2))", &["box"]);
    // Without captures a local function is an ordinary function.
    has("def f(n: int):\n    def sq(x: int): return x * x\n    return sq(n)\nprint(f(3))", &["return sq(n)"]);
    has("def f(n: int):\n    def go(k: int) -> int: return 0 if k == 0 else go(k - 1) + n\n    return go(n)\nprint(f(3))", &["call &self_closure("]);
}

#[test]
fn lambdas_in_top_level_code_share_its_variables() {
    has("n = 1\nf = () => { n = n + 1; m = 5; return m }\nf()\nprint(n)", &["@n = (@n + 1)", "let m: int = 5"]);
    // In a function the same code would make a local variable.
    rejects("n = 1\ndef f(): n += 1\nf()", &["2: "]);
    // The call may set the variable to none again, so it is looked at once more.
    has("n: int? = 1\nf = () => { n = none }\ndef g():\n    if n is not none:\n        f()\n        print(n + 1)\ng()", &["@n! + 1"]);
}

#[test]
fn virtual_calls_only_where_needed() {
    let animals = "class A:\n    def hi(self): return \"a\"\n    def name(self): return \"n\"\nclass B(A):\n    def hi(self): return \"b\"\n";
    has(&format!("{animals}for x in [A(), B()]: print(x.hi(), x.name())"), &["virtual hi(x)", "A_name(x)"]);
    // Objects of `A` are never made, so only one method can be meant.
    lacks(&format!("{animals}xs: list[A] = [B()]\nfor x in xs: print(x.hi())"), &["virtual"]);
}

#[test]
fn structs_change_in_place() {
    has(
        "struct V:\n    x: int\n    def inc(self): self.x += 1\nvs = [V(1)]\nvs[0].inc()\nvs[0].x += 2\nprint(vs[0].x)",
        &["V_inc(vs[0])", "vs[0].x += 2", "-> none inout"],
    );
    rejects(
        "struct V:\n    x: int\n    def inc(self): self.x += 1\ndef make(): return V(1)\nmake().inc()\nconst c = V(1)\nc.inc()",
        &["5: ", "7: "],
    );
}

/// Twelve values of eleven kinds: two are always equal, but finding that out takes more than 11! steps.
#[test]
fn hard_matches_end_with_an_error() {
    let kinds: Vec<String> = (0..11).map(|v| format!("V{v}")).collect();
    // A tuple need not be covered completely, an `enum` must be.
    let fields: Vec<String> = (0..12).map(|i| format!("f{i}: E")).collect();
    let mut src = format!("enum E: {}\nenum W: Nothing, All({})\ndef f(w: W):\n    match w:\n        case Nothing: pass\n", kinds.join(", "), fields.join(", "));
    for (i, j, v) in (0..12).flat_map(|i| (i + 1..12).flat_map(move |j| (0..11).map(move |v| (i, j, v)))) {
        let parts: Vec<String> = (0..12).map(|k| if k == i || k == j { format!("V{v}") } else { "_".into() }).collect();
        src += &format!("        case All({}): pass\n", parts.join(", "));
    }
    let start = std::time::Instant::now();
    rejects(&src, &["too many combinations"]);
    assert!(start.elapsed().as_secs() < 100);
    good(&(src + "        case _: pass\n"));
    assert!(start.elapsed().as_secs() < 100);
    // Many cases alone are no reason to give up.
    let kinds: Vec<String> = (0..3000).map(|v| format!("V{v}")).collect();
    let mut src = format!("enum E: {}\ndef f(e: E) -> int:\n    match e:\n", kinds.join(", "));
    kinds.iter().for_each(|v| src += &format!("        case {v}: return 1\n"));
    good(&src);
    rejects(&src.replace("        case V1234: return 1\n", ""), &["does not cover `V1234`"]);
}

#[test]
fn unused_code_is_removed() {
    let p = good("import math\nimport json\nprint(1)");
    assert!(p.funcs.len() == 2, "{}", p.dump());
    assert!(p.externs.is_empty() && p.slots.is_empty());
}

#[test]
fn exit_closes_open_files() {
    let closes = |src: &str| dump(src).contains("fn close_files(");
    assert!(closes("f = open(\"a\", \"w\")\nf.write(\"x\")\nexit(1)"));
    // Also when an error nobody catches ends the program.
    assert!(closes("print(open(\"a\").read())"));
    assert!(!closes("if len(args()) > 3: exit(1)\nraise ValueError(\"x\")"));
}

#[test]
fn errors_are_tracked() {
    let p = good("def f(x: int) -> int:\n    if x < 0: raise ValueError(\"neg\")\n    return x\ndef g(x: int) -> int:\n    try: return f(x)\n    except Error as e: return 0\nprint(g(1))");
    let raises = |n: &str| p.funcs.iter().find(|f| f.name.starts_with(n)).map(|f| f.raises);
    assert_eq!((raises("f"), raises("g"), raises("t")), (Some(true), Some(false), Some(false)));
    assert!(!p.any_closure_raises);
}

#[test]
fn text_of_objects_nobody_makes() {
    good("try: print(1)\nexcept Error as e: print(e)");
    good("class A: pass\nxs: list[A] = []\nprint(xs)");
}

#[test]
fn exports_stay() {
    let p = good("export def area(w: float, h: float) -> float: return w * h");
    let f = p.funcs.iter().find(|f| f.export.as_deref() == Some("area"));
    assert!(f.is_some_and(|f| f.params.len() == 2), "{}", p.dump());
}

// ---------------------------------------------------------------- diagnostics

#[test]
fn name_errors() {
    rejects("cout = 1\nprint(cuot)", &["2: unknown name `cuot`"]);
    rejects("s = \"a\"\ns.uper()", &["2: "]);
    rejects("import maths", &["1: module `maths` not found"]);
}

#[test]
fn one_mistake_one_message() {
    rejects("x = undefined_name\ny = x + 1\nprint(y.foo, x[3], len(x))\nfor i in x: print(i.a)", &["1: unknown name"]);
    rejects("def f(a: int) -> int: return a.b\nprint(f(1) + f(2))", &["1: "]);
}

#[test]
fn argument_errors() {
    rejects("def f(a: int, b: str): pass\nf(1)", &["2: `f` is missing the argument `b`"]);
    rejects("def f(a: int, b: str): pass\nf(1, 2)", &["2: argument `b` of `f` must be `str`, not `int`"]);
    rejects("def f(a: int): pass\nf(1, 2)", &["2: "]);
    rejects("def f(a: int): pass\nf(1, a=2)", &["2: "]);
    rejects("def f(a: int): pass\nf(b=2)", &["2: "]);
}

#[test]
fn flow_errors() {
    rejects("# strict\ndef f(n: int) -> int:\n    if n > 0: return 1\nprint(f(1))", &["2: not every path of `f` returns a value"]);
    rejects("# strict\ndef f(n: int):\n    if n > 0: x = 1\n    print(x)\nf(1)", &["4: `x` may not have a value here"]);
    rejects("def f(n: int) -> int:\n    if n > 0: return 1\n    return \"a\"\nprint(f(1))", &["3: `f` returns `int`, but this value is `str`"]);
    let mixed = warnings("def f(n: int):\n    if n > 0: return 1\n    return \"a\"\nprint(f(1))");
    assert!(matches!(&mixed[..], [w] if w.starts_with("3: values of several types meet here")), "{mixed:?}");
    rejects("# strict\nx: int? = none\nprint(x + 1)", &["3: `+` does not work between `int?` and `int`"]);
}

#[test]
fn known_optionals() {
    good("x: int? = none\nx = 3\nprint(x + 1)");
    good("def f(x: int?) -> int:\n    if x is none: return 0\n    return x + 1\nprint(f(2))");
    good("def f(x: str?) -> int:\n    while x is not none:\n        return len(x)\n    return 0\nprint(f(\"a\"))");
}

#[test]
fn dead_branches_keep_what_is_known() {
    good("def f(v: int?) -> int:\n    if v is not none:\n        return (v if true else v) - v\n    return 0\nprint(f(3))");
    good("def f(v: int?):\n    while true:\n        if v is none: return\n        break\n        print(v + 1)\nf(3)");
}

#[test]
fn long_literals_are_fast() {
    let items: Vec<String> = (0..20_000).map(|i| format!("({i}, \"n\", {i}.5)")).collect();
    good(&format!("xs = [{}]\nprint(len(xs))", items.join(", ")));
}

#[test]
fn list_literals_fit_their_neighbours() {
    has("print([1] + [none])", &["list[int?]"]);
    has("print([none, 0] + [1])", &["list[int?]"]);
    has("a: list[float] = [1, 2][:1] + [3]\nprint(a)", &["[1.0, 2.0]", "[3.0]"]);
    has("x: float = (6 & 3 | 1 << 2) / 4 + (~1)\nprint(x)", &["/ 4.0"]);
    has("print([1] + [2.5])", &["[1.0]"]);
    has("xs: list[int?] = []\nprint([1] + xs)", &["list_concat([some(1)], xs)"]);
    has("print([1] + [\"a\"])", &["list[Json]"]);
    rejects("print([1, \"a\"] + 2)", &["1: `+` does not work between `list[Json]` and `int`"]);
    has("xs = [1]\nprint(xs + [none])", &["list[int?]"]);
    rejects("xs: list[int] = [1]\nxs = xs + [none]", &["2: elements must have one type: expected `int`, found `none`"]);
    rejects("# strict\nx = 1\nx = none", &["3: "]);
    has("s: str? = none\nprint(len(s))", &["raise TypeError("]);
}

#[test]
fn results_that_never_come() {
    // Without a declared result a function that always raises ends the program flow.
    has("def die(): raise \"x\"\ndef f(n: int) -> int:\n    if n > 0: return n\n    die()\nprint(f(1))", &["fn f"]);
    has("def die(): raise \"x\"\ntry:\n    x = die()\n    print(x + 1, x.foo)\nexcept Error: pass", &["die()"]);
    has("def die(): raise \"x\"\ndef g():\n    var x = die()\n    print(x)\ntry: g()\nexcept Error: pass", &["die()"]);
    has("def todo() -> int: raise \"x\"\ndef g():\n    x = todo()\n    print(x + 1)\ng()", &["(x + 1)"]);
    has("def todo() -> int: raise \"x\"\ndef f() -> int: todo()\nprint(f())", &["f() must return int, not None"]);
}

#[test]
fn recursion() {
    good("def fib(n): return n if n < 2 else fib(n - 1) + fib(n - 2)\nprint(fib(10))");
    good("def fact(n):\n    if n < 2: return 1\n    return n * fact(n - 1)\nprint(fact(5))");
    good("def even(n: int): return true if n == 0 else odd(n - 1)\ndef odd(n: int): return false if n == 0 else even(n - 1)\nprint(even(4))");
    rejects("def f(n): return f(n - 1) + 1\nprint(f(3))", &["1: the return type of the recursive function `f` is not known"]);
}

#[test]
fn match_errors() {
    let e = "enum E:\n    A\n    B(n: int)\n";
    rejects(&format!("{e}def f(e: E) -> int:\n    match e:\n        case A: return 1\nprint(f(A))"), &["5: "]);
    good(&format!("{e}def f(e: E) -> int:\n    match e:\n        case A: return 1\n        case B(n): return n\nprint(f(A))"));
}

#[test]
fn structs_do_not_contain_themselves() {
    rejects("struct N:\n    next: N?\n    v: int\nprint(1)", &["2: struct `N` cannot contain itself"]);
    rejects("struct A:\n    b: (int, B)\nstruct B:\n    a: A\nprint(1)", &["2: ", "4: "]);
    good("struct T:\n    kids: list[T] = []\nprint(T())");
}

#[test]
fn instance_errors_show_the_call() {
    let mut map = SourceMap::default();
    let main = map.add("t.wr", "def f(a, b): return a - b\nprint(f(1, \"x\"))");
    let Err(diags) = compile(&mut map, main, &Files(vec![]), &Options { target: Target::Native, dialect: None, strict: false, tests: Default::default() }) else { panic!("must be rejected") };
    assert_eq!(diags.len(), 1);
    assert!(diags[0].notes.iter().any(|n| n.1.en.contains("while compiling `f(int, str)`")), "{:?}", diags[0]);
}

#[test]
fn unreached_functions_are_checked() {
    rejects("def f(a: int) -> str: return a", &["1: "]);
    // Without all types nothing can be said about a function nobody calls.
    good("def f(a): return a.whatever");
}

#[test]
fn warnings_do_not_stop() {
    let w = warnings("def f() -> int:\n    return 1\n    print(2)\nprint(f())");
    assert!(w.len() == 1 && w[0].starts_with("3: "), "{w:?}");
    let w = warnings("total = 0\ndef add(n: int):\n    total = n\n    print(total)\ndef show(): print(total)\nadd(1)\nshow()");
    assert!(w.len() == 1 && w[0].contains("`total` is a new local variable here"), "{w:?}");
    assert!(warnings("x = 0.1 + 0.2\nprint(x == 0.3)").is_empty());
}

#[test]
fn forgotten_await() {
    let src = "import asyncio\nasync def f(): return 1\ndef each(g: fn()): g()\nasync def main():\n    f()\n    x = f()\n    if x: print(await x)\n    each(f)\n    each(lambda: f())\n    each(lambda: asyncio.create_task(f()))\nasyncio.run(main())";
    let w = warnings(src);
    let wants = ["5: this coroutine never runs", "7: this condition is always true", "8: this function is `async`", "9: this coroutine never runs"];
    assert!(w.len() == wants.len() && w.iter().zip(wants).all(|(g, w)| g.starts_with(w)), "{w:#?}");
}

#[test]
fn help_fits_the_mistake() {
    // An annotated result does not become optional through a `return none`.
    let f = |result: &str| format!("# strict\ndef f(x: int){result}:\n    if x > 0: return 1\nprint(f(0))");
    helps(&f(" -> int"), "write `-> int?`");
    helps(&f(""), "`return none` to make the result optional");
    good(&f(" -> int?"));
    helps("pi: float\nprint(pi)", "give it a value there, for example `= 0.0`");
    helps("def f():\n    print(n)\n    n = 3\nf()", "`n` gets its value only further down");
    helps("def f(a: bool):\n    if a: n = 3\n    print(n)\nf(true)", "write `n = 0` above the `if`");
}

#[test]
fn help_for_calls_and_methods() {
    helps("xs = [2, 1]\nxs = xs.sort()", "use `sorted(xs)`");
    helps("xs = [2, 1]\nys: list[int] = xs.reverse()", "use `reversed(xs)`");
    helps("xs = [2, 1]\nxs = xs.append(3)", "call it on a line of its own");
    let class = "class A:\n    def __init__(self): self.n = 1\n    def step(self, k): return k\n    def go(self): return";
    helps(&format!("{class} step(3)\nprint(A().go())"), "write `self.step(...)`");
    helps(&format!("{class} n\nprint(A().go())"), "write `self.n`");
    helps(&format!("{class} n\nprint(A().n)"), "write `self.n`");
    helps("for x in range(0, 1, 0.1): print(x)", "count with whole numbers");
}

#[test]
fn long_tuples_are_not_endless() {
    good(&format!("t = ({})\nprint(len(t), t[5])", "1, ".repeat(3000)));
}

#[test]
fn forgotten_super() {
    let animal = "class Animal:\n    def __init__(self, name):\n        self.name = name\n";
    let dog = format!("{animal}class Dog(Animal):\n    def __init__(self, name, age):\n        self.age = age\nd = Dog(\"Rex\", 3)\n");
    let shown = format!("{dog}print(d.name)");
    rejects(&shown, &["the field `name` of `Animal` gets no value"]);
    helps(&shown, "write `super().__init__(name)`");
    // Known from another object, the field has an empty value: the program can run.
    let w = warnings(&format!("{shown}\nprint(Animal(\"x\").name)"));
    assert!(w.len() == 1 && w[0].contains("the field `name` of `Animal` gets no value"), "{w:?}");
    // Every way to give the field its value is fine.
    for body in ["super().__init__(\"a\")", "Animal.__init__(self, \"a\")", "self.name = \"a\"", "self.fill()"] {
        let class = format!("class Dog(Animal):\n    def __init__(self): {body}\n    def fill(self): self.name = \"b\"");
        let w = warnings(&format!("{animal}{class}\nprint(Dog().name)"));
        assert!(w.is_empty(), "{body}: {w:?}");
    }
}

#[test]
fn stops_raise_only_inside_try() {
    // Whether the program contains the function that raises the error of a missing key, a wrong index, ...
    let raises = |src: &str, name: &str| good(src).funcs.iter().any(|f| f.name.contains(name));
    let f = "def f(d: dict[str, int]) -> int: return d[\"b\"]\n";
    assert!(!raises(&format!("{f}print(f({{}}))"), "__raise_key"));
    assert!(raises(&format!("{f}try: print(f({{}}))\nexcept KeyError: print(0)"), "__raise_key"));
    assert!(raises(&format!("{f}try: print(f({{}}))\nfinally: print(0)"), "__raise_key"));
    // This handler does not wait for a missing key.
    assert!(!raises(&format!("{f}try: print(f({{}}))\nexcept ValueError: print(0)"), "__raise_key"));
    // `f` is called outside of `try` only.
    assert!(!raises(&format!("{f}print(f({{}}))\ntry: print(int(\"1\"))\nexcept KeyError: print(0)"), "__raise_key"));
    let try_ = |body: &str, class: &str| format!("d = {{\"a\": 1}}\nxs = [1]\ntry:\n    print({body})\nexcept {class}:\n    print(0)");
    assert!(raises(&try_("xs[len(d)]", "LookupError"), "__raise_index"));
    assert!(raises(&try_("1 % len(d)", "(ValueError, ZeroDivisionError)"), "__raise_zero"));
    assert!(warnings(&try_("d[\"b\"]", "KeyError")).is_empty());
}

/// The checker compares an override with its base only where a program calls the method and has an object of
/// the subclass, so no test of a single class sees a mistake in the library.
#[test]
fn library_overrides_fit() {
    use wear_syntax::map::HashMap;
    use wear_syntax::ast::{ClassDef, FuncDef, StmtKind, TypeExpr, TypeExprKind};
    let mut map = SourceMap::default();
    let mut classes: HashMap<String, std::rc::Rc<ClassDef>> = HashMap::default();
    for name in crate::std_module_names().chain(["prelude"]) {
        let (module, _) = wear_syntax::parse_snippet(&mut map, name, crate::std_source(name).expect("a module"));
        for s in module.body {
            if let StmtKind::Class(c) = s.kind {
                classes.insert(c.name.name.to_string(), c);
            }
        }
    }
    // The type as it is written, without the module in front of a name.
    let shown = |t: &TypeExpr| {
        let text = &map.file(t.span.file).text[t.span.lo as usize..t.span.hi as usize];
        text.rsplit('.').next().unwrap_or(text).to_string()
    };
    let types = |f: &FuncDef| f.params.iter().map(|p| p.ty.as_ref().map(&shown)).collect::<Vec<_>>();
    let base_of = |c: &ClassDef| match &c.base.as_ref()?.kind {
        TypeExprKind::Name { path, .. } => classes.get(&*path[path.len() - 1].name),
        _ => None,
    };
    let mut seen = 0;
    for c in classes.values() {
        let mut base = base_of(c);
        while let Some(b) = base {
            for m in c.methods.iter().filter(|m| &*m.name.name != "__init__") {
                let same = b.methods.iter().filter(|o| o.name.name == m.name.name && o.params.len() == m.params.len());
                for o in same {
                    seen += 1;
                    assert_eq!(types(m), types(o), "{}.{} and {}.{}", c.name.name, m.name.name, b.name.name, o.name.name);
                }
            }
            base = base_of(b);
        }
    }
    assert!(seen > 20, "only {seen} overrides found");
}

#[test]
fn modules() {
    let files = Files(vec![
        ("lib/shapes.wr", "from lib.base import unit\ndef area(w: int) -> int: return w * unit()\nvar count = 0\n"),
        ("lib/base.wr", "def unit() -> int: return 2\n"),
    ]);
    let ok = run("main.wr", "import lib.shapes as s\nimport lib.shapes\nfrom lib.shapes import area\ns.count += 1\nprint(s.area(2), shapes.count, area(3))", &files, Target::Native);
    let texts: Vec<&String> = ok.1.iter().map(|m| &m.text).collect();
    assert!(ok.0.is_some(), "{texts:?}");
    let cyc = Files(vec![("a.wr", "import b\n"), ("b.wr", "import a\n")]);
    let (p, ms) = run("main.wr", "print(1)\nimport a", &cyc, Target::Native);
    assert!(p.is_none());
    assert_eq!((ms.len(), ms[0].line, ms[0].file.as_str()), (1, 2, "main.wr"));
    assert!(ms[0].text.contains("a.wr -> b.wr -> a.wr"), "{}", ms[0].text);
    // Every backend writes the exported functions under their own name.
    let files = Files(vec![("a.wr", "export def go(x: int) -> int: return x\n"), ("pkg/mod.wr", ""), ("pkg/part.wr", "export def go() -> int: return 1\n")]);
    let run = |text: &str| run("main.wr", text, &files, Target::Native);
    let (p, ms) = run("import a, pkg.part");
    assert!(p.is_none() && ms[0].text.contains("two functions with the name `go`"), "{}", ms[0].text);
    let (p, ms) = run("import pkg.part\npkg.go()");
    assert!(p.is_none() && ms[0].text.contains("`pkg` itself is not imported") && ms[0].help.contains("import pkg"), "{}", ms[0].text);
}

/// A program with the package `colors` in the folder `p/wear-colors`.
struct WithPackage(Files);

impl Loader for WithPackage {
    fn load(&self, path: &str) -> Option<String> {
        self.0.load(path)
    }
    fn home(&self, path: &str) -> Home {
        let folder = "p/wear-colors/";
        if path.starts_with(folder) { Home::Package(folder.into()) } else { Home::Project(String::new()) }
    }
    fn package(&self, name: &str) -> Option<String> {
        ["colors", "json", "util"].contains(&name).then(|| "p/wear-colors/".to_string())
    }
    fn packages(&self) -> Vec<String> {
        vec!["colors".into()]
    }
    fn advice(&self, name: &str) -> Option<(String, String)> {
        (name == "gone").then(|| ("get it".to_string(), "ambil".to_string()))
    }
}

#[test]
fn packages() {
    let files = WithPackage(Files(vec![
        ("p/wear-colors/mod.wr", "import util\nimport json\ndef name() -> str: return __name__ + util.who() + json.dumps(1)\n"),
        ("p/wear-colors/util.wr", "def who() -> str: return \"package\"\n"),
        ("p/wear-colors/peek.wr", "import own\n"),
        ("p/wear-colors/leave.wr", "import \"../../own.wr\"\n"),
        ("p/wear-colors/codes.wr", "import colors.util\nexport def code() -> str: return __name__\n"),
        ("p/wear-colors/indo.wr", "import colors.codes\nfungsi nama() -> teks: kembalikan colors.codes.code()\n"),
        ("util.wr", "def who() -> str: return \"program\"\n"),
        ("own.wr", "x = 1\n"),
    ]));
    let run = |text: &str| run("a/main.wr", text, &files, Target::Native);
    let (p, ms) = run("import colors, util, json\nimport colors.util as inner\nprint(colors.name(), util.who(), inner.who(), json.dumps(1))");
    let p = p.unwrap_or_else(|| panic!("{:?}", ms.iter().map(|m| &m.text).collect::<Vec<_>>())).dump();
    assert!(p.contains("\"colors\"") && p.contains("\"program\"") && p.contains("\"package\""), "{p}");
    // `import colors.codes` reads the package itself as well, before the part. What a package exports is not for the host of
    // the program, and the language that the program is written in says nothing about the package.
    let source = "import colors.indo\nexport def code() -> str: return colors.name() + colors.indo.nama()";
    let mut map = wear_syntax::source::SourceMap::new();
    let main = map.add("a/main.wr", source);
    let p = compile(&mut map, main, &files, &Options { target: Target::Js, dialect: Some("en".into()), strict: false, tests: Default::default() });
    let p = p.unwrap_or_else(|ds| panic!("{}", ds[0].msg.en)).program;
    assert_eq!(p.funcs.iter().filter(|f| f.export.is_some()).count(), 1);
    let p = p.dump();
    assert!(p.contains("\"colors.codes\"") && p.contains("\"colors\"") && !p.contains("\"colors.indo\""), "{p}");
    for (text, message, help) in [
        ("import colors.peek", "module `own` not found", ""),
        ("import colors.leave", "file \"../../own.wr\" not found", "own folder"),
        ("import gone", "module `gone` not found", "get it"),
        ("import gone.part", "module `gone.part` not found", "get it"),
        ("import colors.none", "module `colors.none` not found", "p/wear-colors/none.wr"),
        ("import colours", "module `colours` not found", "did you mean `colors`?"),
        ("import colors.jso", "module `colors.jso` not found", "p/wear-colors/jso.wr"),
    ] {
        let (p, ms) = run(text);
        assert!(p.is_none() && ms[0].text.contains(message) && ms[0].help.contains(help), "{text}: {} ({})", ms[0].text, ms[0].help);
    }
}

#[test]
fn deep_nesting_is_not_a_crash() {
    let deep = format!("print({}1{})", "(".repeat(400), ")".repeat(400));
    check(&deep);
    check(&format!("print({}1)", "1 + ".repeat(20_000)));
    check(&format!("x = {}1{}", "[".repeat(3000), "]".repeat(3000)));
    let mut many = String::new();
    for i in 0..2000 {
        many.push_str(&format!("def f{i}(x): return f{}(x)\n", i + 1));
    }
    many.push_str("def f2000(x): return x\nprint(f0(1))");
    check(&many);
}
