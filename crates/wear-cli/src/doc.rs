//! `wear doc`: what the standard library offers, taken from its source.

use crate::args::Opts;
use crate::builtins;
use crate::front::EXIT_USAGE;
use crate::ui::{self, tr};
use wear_sema::{std_module_names, std_source};
use wear_syntax::diag::Lang;

pub fn doc(opts: &Opts) -> Result<i32, i32> {
    let Some(name) = opts.files.first() else {
        ui::out(&overview());
        return Ok(0);
    };
    let path = name.replace('.', "/");
    let text = if std_module_names().any(|m| m == path) {
        let source = std_source(&path).unwrap_or_default();
        format!("{}{}", intro(source), entries(source))
    } else if let Some(text) = type_methods(name).or_else(|| function(name)).or_else(|| member(name)).or_else(|| anywhere(name)) {
        text
    } else {
        ui::error(&tr!("there is no module, type or function `{name}`", "tidak ada modul, tipe, atau fungsi `{name}`"));
        ui::help(&tr!("`wear doc` lists what there is", "`wear doc` menampilkan semua yang ada"));
        return Err(EXIT_USAGE);
    };
    ui::out(&text);
    Ok(0)
}

const TYPES: [&str; 11] = ["str", "bytes", "bytearray", "list", "dict", "set", "int", "float", "complex", "Error", "File"];

fn overview() -> String {
    let modules: Vec<String> = std_module_names().map(|m| m.replace('/', ".")).collect();
    let functions: Vec<&str> = builtins::FUNCTIONS.iter().map(|d| d.name).collect();
    let mut out = String::new();
    for (title, names) in [
        (tr!("modules", "modul"), modules.join(" ")),
        (tr!("types", "tipe"), TYPES.join(" ")),
        (tr!("functions", "fungsi"), functions.join(" ")),
    ] {
        out += &format!("{title}\n{}\n", wrapped(&names));
    }
    out + &tr!("More: wear doc json, wear doc str, wear doc sorted\n", "Selengkapnya: wear doc json, wear doc str, wear doc sorted\n")
}

fn wrapped(words: &str) -> String {
    let mut out = String::from(" ");
    let mut width = 1;
    for w in words.split(' ') {
        if width + w.len() > 78 {
            out.push_str("\n ");
            width = 1;
        }
        out.push(' ');
        out.push_str(w);
        width += w.len() + 1;
    }
    out.push('\n');
    out
}

fn function(name: &str) -> Option<String> {
    let d = builtins::FUNCTIONS.iter().find(|d| d.name == name)?;
    Some(format!("{}\n    {}\n", d.signature, if ui::lang() == Lang::Id { d.id } else { d.en }))
}

/// `math.sqrt`, `json.Json.get`, `str.upper`
fn member(name: &str) -> Option<String> {
    let (owner, last) = name.rsplit_once('.')?;
    let path = owner.replace('.', "/");
    if std_module_names().any(|m| m == path) {
        return in_module(&path, last);
    }
    let whole = type_methods(owner).or_else(|| member(owner))?;
    let inside: String = whole.lines().filter_map(|l| l.strip_prefix("    ")).map(|l| format!("{l}\n")).collect();
    select(&inside, last)
}

/// A name without its module: `Path` is `pathlib.Path`.
fn anywhere(name: &str) -> Option<String> {
    let found = std_module_names().filter_map(|m| {
        let text = select(&entries(std_source(m)?), name)?;
        Some(format!("from {} import {name}\n\n{text}", m.replace('/', ".")))
    });
    Some(found.collect::<Vec<_>>().join("\n")).filter(|t| !t.is_empty())
}

fn in_module(module: &str, name: &str) -> Option<String> {
    let source = std_source(module)?;
    // `os.join` comes from `os.path`.
    let imported = || {
        source.lines().find_map(|l| {
            let (from, names) = l.strip_prefix("from ")?.split_once(" import ")?;
            let is_it = |n: &&str| n.trim().rsplit(" as ").next() == Some(name);
            let original = names.split(',').find(is_it)?.trim().split(" as ").next()?;
            in_module(&from.replace('.', "/"), original)
        })
    };
    select(&entries(source), name).or_else(imported)
}

/// The declarations called `name` from the output of [`entries`], with everything that belongs to them.
fn select(entries: &str, name: &str) -> Option<String> {
    let mut on = false;
    let mut out = String::new();
    for line in entries.lines() {
        if !line.starts_with(' ') {
            on = declared(line) == Some(name);
        }
        if on {
            out += &format!("{line}\n");
        }
    }
    (!out.is_empty()).then_some(out)
}

/// The name in the header of a declaration.
fn declared(header: &str) -> Option<&str> {
    let words = header.split(|c: char| !c.is_alphanumeric() && c != '_').filter(|w| !w.is_empty());
    words.skip_while(|w| matches!(*w, "extern" | "js" | "c" | "async" | "def" | "class" | "struct" | "enum" | "const" | "alias" | "extend" | "static")).next()
}

/// Methods from the `extend` blocks and classes of the prelude.
fn type_methods(name: &str) -> Option<String> {
    let source = std_source("prelude")?;
    let mut out = String::new();
    let mut inside = false;
    let mut block = String::new();
    for line in source.lines() {
        if !line.starts_with([' ', '#']) && !line.is_empty() {
            let mut words = line.split(|c: char| !c.is_alphanumeric() && c != '_').filter(|w| !w.is_empty());
            inside = matches!(words.next(), Some("extend" | "class" | "struct")) && words.next() == Some(name);
        }
        if inside {
            block.push_str(line);
            block.push('\n');
        }
    }
    out += &entries(&block);
    (!block.is_empty()).then_some(out)
}

/// The comment at the top of a module.
pub fn intro(source: &str) -> String {
    let lines = source.lines().map_while(|l| l.strip_prefix('#'));
    let lines: Vec<&str> = lines.map(|l| l.strip_prefix(' ').unwrap_or(l).trim_end()).collect();
    if lines.is_empty() { String::new() } else { format!("{}\n\n", lines.join("\n")) }
}

/// Headers of all public declarations with the comments that belong to them.
fn entries(source: &str) -> String {
    let lines: Vec<&str> = source.lines().collect();
    let first = lines.iter().take_while(|l| l.starts_with('#')).count();
    let mut out = String::new();
    let mut hidden = false;
    for (i, line) in lines.iter().enumerate().skip(first) {
        let text = line.trim_start();
        let depth = line.len() - text.len();
        if depth == 0 && !text.is_empty() && !text.starts_with('#') {
            hidden = false;
        }
        let Some(header) = header(text).or_else(|| if depth == 0 { variable(text) } else { None }) else { continue };
        if depth > 4 || hidden || declared(header).is_some_and(|n| n.starts_with('_')) {
            hidden |= depth == 0;
            continue;
        }
        let pad = " ".repeat(depth);
        out += &format!("{pad}{header}\n");
        for l in about(&lines, i) {
            out += &format!("{pad}    {l}\n");
        }
    }
    out
}

/// The comment above the declaration in line `i` (counted from 0), or the one in the first lines of its body.
pub fn about<'a>(lines: &[&'a str], i: usize) -> Vec<&'a str> {
    let top = lines.iter().take_while(|l| l.starts_with('#')).count();
    let comment = |l: &str| l.trim_start().strip_prefix("# ").is_some_and(|c| !c.starts_with("---"));
    let indent = |l: &str| l.len() - l.trim_start().len();
    let depth = indent(lines[i]);
    // The one at the top of a file is about the file when an empty line follows.
    let above = lines[if top < i { top } else { 0 }..i].iter().rev();
    let mut about: Vec<&&str> = above.take_while(|l| comment(l) && indent(l) == depth).collect();
    about.reverse();
    if about.is_empty() {
        about = lines[i + 1..].iter().take_while(|l| comment(l) && indent(l) > depth).collect();
        // In a class it may belong to the first method.
        if lines.get(i + 1 + about.len()).is_some_and(|l| header(l.trim_start()).is_some()) {
            about.clear();
        }
    }
    about.into_iter().map(|l| l.trim_start().trim_start_matches("# ")).collect()
}

/// A declaration without its body.
fn header(line: &str) -> Option<&str> {
    let word = line.strip_prefix("async ").unwrap_or(line).split([' ', '(']).next()?;
    match word {
        "def" | "class" | "struct" | "enum" | "extend" => {
            let mut depth = 0;
            let end = line.char_indices().find(|(_, c)| {
                match c {
                    '(' | '[' | '{' => depth += 1,
                    ')' | ']' | '}' => depth -= 1,
                    _ => {}
                }
                *c == ':' && depth == 0
            });
            Some(&line[..end.map_or(line.len(), |e| e.0)])
        }
        "extern" => Some(line.split(" = \"").next().unwrap_or(line).trim_end_matches(':')),
        "const" | "alias" => Some(line),
        _ => None,
    }
}

/// A variable of a module: with its type or a short value, else only the name.
fn variable(line: &str) -> Option<&str> {
    let (left, value) = line.split_once(" = ")?;
    let name = left.split(':').next()?;
    if name.is_empty() || !name.chars().all(|c| c.is_alphanumeric() || c == '_') {
        return None;
    }
    let plain = value.chars().all(|c| c.is_alphanumeric() || "-._/\"".contains(c));
    Some(if left == name && plain { line } else { left })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shows_public_declarations() {
        let source = "# About.\n\n# Doubles.\ndef twice(x: int = 3) -> int: return x * 2\ndef _hidden(): pass\nclass _P:\n    def f(self): pass\nclass Q:\n    # Goes.\n    def go(self, s: str = \":\"):\n        pass\n    def __len__(self): return 0\n";
        assert_eq!(intro(source), "About.\n\n");
        assert_eq!(
            entries(source),
            "def twice(x: int = 3) -> int\n    Doubles.\nclass Q\n    def go(self, s: str = \":\")\n        Goes.\n"
        );
    }

    #[test]
    fn shows_variables() {
        let source = "# About.\n\n# Not found.\nENOENT = 2\n_cache = 1\nargv: list[str] = f()\nname = \"nt\" if w else \"posix\"\nsep = \"/\"\ndef f():\n    inner = 1\nf(a = 1)\n";
        assert_eq!(entries(source), "ENOENT = 2\n    Not found.\nargv: list[str]\nname\nsep = \"/\"\ndef f()\n");
    }

    #[test]
    fn code_in_the_introduction_keeps_its_form() {
        assert_eq!(intro("# Web.\n#\n#   def f():\n#       go()\n\nx = 1\n"), "Web.\n\n  def f():\n      go()\n\n");
    }

    #[test]
    fn finds_the_comment_of_a_declaration() {
        assert_eq!(about(&["# About.", "", "# One.", "# Two.", "def f():", "    pass"], 4), ["One.", "Two."]);
        assert_eq!(about(&["# About.", "", "def f():", "    # Inside.", "    pass"], 2), ["Inside."]);
        assert_eq!(about(&["# One.", "def f(): pass"], 1), ["One."]);
        assert_eq!(about(&["# About.", "", "def f(): pass"], 2), [""; 0]);
    }

    #[test]
    fn finds_single_names() {
        for (name, first) in [
            ("math.sqrt", "def sqrt(x: float) -> float"),
            ("json.loads", "def loads(text: str) -> Json"),
            ("os.path.join", "def join("),
            ("os.join", "def join("),
            ("math.pi", "const pi = 3.14"),
            ("str.upper", "def upper(self) -> str\n"),
            ("asyncio.wait_for", "async def wait_for(aw, timeout: float?)\n"),
            ("pathlib.Path", "class Path"),
        ] {
            assert!(member(name).unwrap_or_default().starts_with(first), "{name}: {:?}", member(name));
        }
        assert!(member("json.Json.get").unwrap().contains("def get("));
        assert!(anywhere("Path").unwrap().starts_with("from pathlib import Path\n\nclass Path"));
        for name in ["math.nothing", "nothing.sqrt", "str.nothing", "math."] {
            assert_eq!(member(name), None, "{name}");
        }
        assert_eq!(anywhere("nothing"), None);
    }

    #[test]
    fn everything_in_the_overview_exists() {
        for t in TYPES {
            assert!(type_methods(t).is_some(), "{t}");
        }
        // These only make an import work, a comment says so.
        let import_only = ["abc", "collections/abc", "concurrent", "concurrent/futures/process", "dataclasses", "enum", "multiprocessing/connection", "multiprocessing/dummy", "urllib"];
        for m in std_module_names() {
            let source = std_source(m).unwrap();
            assert_eq!(entries(source).is_empty(), import_only.contains(&m), "{m}");
            assert!(!import_only.contains(&m) || !intro(source).is_empty(), "{m}");
        }
    }
}
