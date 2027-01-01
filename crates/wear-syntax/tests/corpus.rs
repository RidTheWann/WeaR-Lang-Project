//! Checks over every WeaR source file in the repository.

use std::path::{Path, PathBuf};
use wear_syntax::diag::{Diag, Lang};
use wear_syntax::source::SourceMap;
use wear_syntax::{fmt, parse_module, translate, ParseOptions};

fn collect(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for e in entries.flatten() {
        let path = e.path();
        let name = e.file_name();
        if path.is_dir() {
            // `fail` holds programs with errors on purpose.
            let hidden = name.to_string_lossy().starts_with('.');
            if !hidden && !["target", "fail", "node_modules"].iter().any(|s| name == *s) {
                collect(&path, out);
            }
        } else if path.extension().is_some_and(|x| x == "wr") {
            out.push(path);
        }
    }
}

fn corpus() -> Vec<(String, String)> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut files = vec![];
    collect(&root, &mut files);
    files.sort();
    let texts: Vec<_> = files
        .into_iter()
        .filter_map(|p| Some((p.display().to_string(), std::fs::read_to_string(&p).ok()?)))
        .collect();
    assert!(texts.iter().any(|(p, _)| p.ends_with("compiler.wr")), "the repository files were not found");
    texts
}

fn parse(path: &str, text: &str) -> (SourceMap, String, Vec<Diag>) {
    let mut map = SourceMap::new();
    let file = map.add(path, text);
    let (module, diags) = parse_module(&map, file, &ParseOptions::default());
    let tree = format!("{:?}", module.body);
    (map, tree, diags)
}

fn errors(map: &SourceMap, diags: &[Diag]) -> String {
    diags.iter().filter(|d| d.is_error()).map(|d| d.render(map, Lang::En, false)).collect()
}

/// Debug text of a tree without positions.
fn strip(tree: &str) -> String {
    let mut out = String::new();
    let mut rest = tree;
    while let Some(i) = rest.find("Span { file: FileId(") {
        out.push_str(&rest[..i]);
        rest = &rest[i..];
        rest = rest.find('}').map_or("", |e| &rest[e + 1..]);
    }
    out + rest
}

#[test]
fn every_file_parses() {
    for (path, text) in corpus() {
        let (map, _, diags) = parse(&path, &text);
        assert!(!diags.iter().any(Diag::is_error), "{}", errors(&map, &diags));
    }
}

#[test]
fn formatting_is_stable_and_keeps_the_program() {
    for (path, text) in corpus() {
        let once = fmt::format(&text, &ParseOptions::default()).unwrap_or_else(|d| panic!("{path}: {d:?}"));
        let twice = fmt::format(&once, &ParseOptions::default()).unwrap_or_else(|d| panic!("{path}: {d:?}"));
        assert!(once == twice, "{path} changes when it is formatted again");
        let (_, before, _) = parse(&path, &text);
        let (_, after, _) = parse(&path, &once);
        assert!(strip(&before) == strip(&after), "{path} means something else after formatting");
        assert!(once.lines().all(|l| l == l.trim_end()) || text.contains("\"\"\"") || text.contains("/*"), "{path}");
    }
}

#[test]
fn translation_round_trip() {
    for (path, text) in corpus() {
        let (_, before, _) = parse(&path, &text);
        for to in ["en", "id", "es", "pt", "fr", "de", "ja", "jv", "ms", "nl"] {
            // A file may use a name that is a keyword elsewhere; that is refused with a message.
            let there = match translate::translate(&text, None, to) {
                Ok(t) => t,
                Err(d) => {
                    assert!(d.iter().all(|d| d.msg.en.contains("is a keyword in the dialect")), "{path} -> {to}: {d:?}");
                    continue;
                }
            };
            let (map, _, diags) = parse(&path, &there);
            assert!(!diags.iter().any(Diag::is_error), "{path} -> {to}: {}", errors(&map, &diags));
            let back = match translate::translate(&there, None, "en") {
                Ok(t) => t,
                Err(d) => panic!("{path} -> {to} -> en: {d:?}"),
            };
            let (_, after, _) = parse(&path, &back);
            let reference = translate::translate(&text, None, "en").map(|t| strip(&parse(&path, &t).1));
            let after = strip(&after);
            assert!(reference.as_ref().is_ok_and(|r| *r == after) || strip(&before) == after, "{path} -> {to} -> en differs");
        }
    }
}

/// Small deterministic generator, enough to pick positions.
struct Random(u64);
impl Random {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % n.max(1) as u64) as usize
    }
}

/// Parses broken text: any result is fine as long as there is one and it can be shown.
fn survive(text: &str) {
    let mut map = SourceMap::new();
    let file = map.add("broken.wr", text);
    let (_, diags) = parse_module(&map, file, &ParseOptions::default());
    for d in &diags {
        assert!((d.span.hi as usize) <= text.len() && d.span.lo <= d.span.hi, "{:?} in {} bytes", d.span, text.len());
        assert!(!d.msg.en.is_empty() && !d.msg.id.is_empty());
        d.render(&map, Lang::Id, false);
    }
    if !diags.iter().any(Diag::is_error) {
        // Whatever is accepted must also survive the formatter.
        if let Ok(once) = fmt::format(text, &ParseOptions::default()) {
            let twice = fmt::format(&once, &ParseOptions::default());
            assert_eq!(twice.as_deref().ok(), Some(once.as_str()), "source:\n{text}");
        } else {
            panic!("accepted but not formatted:\n{text}");
        }
    }
}

const SAMPLE: &str = r#"#!/usr/bin/env wear
# comment
import math, "lib.wr"
from a.b import c as d, e
@static
export def f[T](a: list[T], b: fn(int) -> str? = none) -> (int, str) {
    match a { case [] { } case Circle(r, _) | Shape.Dot if r > 1 { return 1, "x" } }
    try: raise ValueError(f"bad {a[1:2]!r:>10} {b=} {{}}")
    except A, B as e: print e
    finally:
        del a[0]
}
class Dog(Animal):
    """doc"""
    name: str = "x"; age = 1
    const MAX = 10
    def bark(self, *args): self.x += -1 ** 2 if not self else x!.y?.z ?? 3
enum E: A(x: int), B, C
extern def beep(f: float):
    c "beep"
    js "(f) => f"
xs = [x * 2 for x in range(10) if x % 2 == 0] /* c */
g(() => { selama benar { berhenti } }, k=(a, b) => a + b, { "a": 1, 'b': { 1, 2 } })
"#;

#[test]
fn prefixes_do_not_crash() {
    let files = corpus();
    let mut texts: Vec<&str> = vec![SAMPLE];
    // Long files are covered by the mutations.
    texts.extend(files.iter().map(|(_, t)| t.as_str()).filter(|t| t.len() < 2500));
    for text in texts {
        for i in (0..=text.len()).filter(|&i| text.is_char_boundary(i)) {
            survive(&text[..i]);
        }
    }
}

#[test]
fn suffixes_do_not_crash() {
    for i in (0..=SAMPLE.len()).filter(|&i| SAMPLE.is_char_boundary(i)) {
        survive(&SAMPLE[i..]);
    }
}

#[test]
fn mutations_do_not_crash() {
    const PIECES: &[&str] = &[
        "(", ")", "[", "]", "{", "}", ":", ",", ";", "\n", "\n    ", "\n  ", "\t", "\"", "'", "\"\"\"", "f\"{", "}\"", "=", "==", "=>", "->",
        "!", "?", "??", "?.", ".", "...", "#", "//", "/*", "*/", "\\", "\\\n", "if ", "jika ", "else", "lainnya ", "def ", "class ", "match ",
        "case ", "print ", "cetak", "return", "not ", "in ", "is ", "lambda ", "for ", "try", "except", "0", "1.", "0x", "9e9", "é", "日本", "“",
        "++", "--", "+", "-", "*", "**", "|", "@", "$", "\0", "\r", "self", "extern ", "enum ", "type ", "div", "import ", "from ", "weak ",
    ];
    let files = corpus();
    // `WEAR_FUZZ=20` runs twenty times as many cases with other random numbers.
    let more: u64 = std::env::var("WEAR_FUZZ").ok().and_then(|v| v.parse().ok()).unwrap_or(1).max(1);
    let mut rng = Random(0x9E37_79B9_7F4A_7C15 ^ (more - 1));
    let count = |len: usize| if len > 20_000 { 20 * more } else { 120 * more };
    let mut texts: Vec<&str> = files.iter().map(|(_, t)| t.as_str()).collect();
    texts.push(SAMPLE);
    texts.push(SAMPLE);
    for text in texts {
        let chars: Vec<char> = text.chars().collect();
        for _ in 0..count(text.len()) {
            let mut c = chars.clone();
            for _ in 0..1 + rng.below(4) {
                let i = rng.below(c.len() + 1);
                match rng.below(4) {
                    0 => {
                        let end = (i + 1 + rng.below(12)).min(c.len());
                        c.drain(i.min(end)..end);
                    }
                    1 => {
                        let piece = PIECES[rng.below(PIECES.len())];
                        c.splice(i..i, piece.chars());
                    }
                    2 => {
                        let j = rng.below(c.len() + 1);
                        let end = (j + rng.below(60)).min(c.len());
                        let copy = c[j.min(end)..end].to_vec();
                        c.splice(i..i, copy);
                    }
                    _ => {
                        let j = rng.below(c.len().max(1));
                        if i < c.len() && j < c.len() {
                            c.swap(i, j);
                        }
                    }
                }
            }
            survive(&c.into_iter().collect::<String>());
        }
    }
}

#[test]
fn deep_nesting_is_an_error_not_a_crash() {
    for piece in [
        "(", "[", "{", "{1:", "f(", "x[", "-", "!", "not ", "~", "a ** ", "a ?? ", "lambda: ", "x => ", "() => { ", "if x { ", "a if b else ", "f\"{",
        "x: (", "x: fn(", "x: list[", "match x { case 1 { ", "match x { case (", "class A { def f(self) { ", "++", "a.b(", "for x in [", "if a: ",
        "a < (", "a + (", "a or not (",
    ] {
        survive(&piece.repeat(5000));
    }
    for (open, close) in [("(", ")"), ("[", "]"), ("{1: ", "}"), ("f(", ")"), ("if x { ", "}"), ("x => (", ")"), ("(() => { ", "})")] {
        survive(&format!("{}1{}", open.repeat(3000), close.repeat(3000)));
        survive(&format!("x = {}1{}", open.repeat(100), close.repeat(100)));
    }
    let mut stairs = String::new();
    for i in 0..3000 {
        stairs.push_str(&" ".repeat(i));
        stairs.push_str("if x:\n");
    }
    survive(&stairs);
    for link in [" + 1", ".a", "()", "[0]", "!", " and x", " == 1", " ?? 1", " if a else b", " = x"] {
        survive(&format!("x{}", link.repeat(20_000)));
    }
    survive(&"x\n".repeat(50_000));
    survive(&";".repeat(50_000));
    survive(&"else:\n".repeat(20_000));
}

/// `tests/fail/syntax_*.wr` say on which lines an error is expected and what it contains.
#[test]
fn expected_syntax_errors() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fail");
    let mut problems = String::new();
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        if !name.starts_with("syntax_") || !name.ends_with(".wr") {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(e.path()) else { continue };
        let (map, _, diags) = parse(&name, &text);
        let mut found: Vec<(usize, &Diag)> =
            diags.iter().filter(|d| d.is_error()).map(|d| (map.line_col(d.span.file, d.span.lo).0, d)).collect();
        for (n, line) in text.lines().enumerate() {
            let Some((_, wanted)) = line.split_once("# error:") else { continue };
            match found.iter().position(|(l, d)| *l == n + 1 && d.msg.en.contains(wanted.trim())) {
                Some(i) => drop(found.remove(i)),
                None => problems.push_str(&format!("{name}:{}: no error `{}`\n", n + 1, wanted.trim())),
            }
        }
        if !text.contains("# error:") {
            // Only says that the program must be rejected.
            if found.is_empty() {
                problems.push_str(&format!("{name}: no error\n"));
            }
            continue;
        }
        for (_, d) in found {
            problems.push_str(&format!("{name}: unexpected:\n{}", d.render(&map, Lang::En, false)));
        }
    }
    assert!(problems.is_empty(), "{problems}");
}
