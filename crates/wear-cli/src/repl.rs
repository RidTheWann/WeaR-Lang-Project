//! `wear repl`. Every entry recompiles the session so far and runs it again; a marker in the output
//! separates what earlier entries printed from what is new.

use crate::args::{Mode, Opts};
use crate::build::Kind;
use crate::front::{self, DiskLoader, Unit};
use crate::proc;
use crate::symbols;
use crate::toolchain;
use crate::ui::{self, tr};
use crate::{run, STACK};
use std::io::{BufRead, IsTerminal, Read, Write};
use std::path::Path;
use std::process::Stdio;
use wear_syntax::ast::{ExprKind, StmtKind};
use wear_syntax::diag::Diag;
use wear_syntax::source::{FileId, SourceMap};

const MARK: &str = "\u{1}wear-repl\u{1}";

struct Entry {
    text: String,
    /// Functions and types it declares. A later entry with the same names replaces it.
    defines: Vec<String>,
}

struct Session {
    entries: Vec<Entry>,
    kind: Kind,
    opts: Opts,
}

pub fn repl(opts: &Opts) -> Result<i32, i32> {
    let kind = match opts.target {
        Some(_) => run::run_kind(opts)?,
        // Starting a JavaScript engine takes less time than running a C compiler.
        None if toolchain::js_engine().is_some() => Kind::Js,
        None => run::run_kind(opts)?,
    };
    let interactive = std::io::stdin().is_terminal();
    let version = env!("CARGO_PKG_VERSION");
    if interactive {
        ui::outln(&tr!("WeaR {version}. :help for help, :quit to leave.", "WeaR {version}. :help untuk bantuan, :quit untuk keluar."));
    }
    let mut session = Session { entries: vec![], kind, opts: opts.clone() };
    let mut input = std::io::stdin().lock();
    loop {
        let Some(entry) = read_entry(&mut input, interactive) else {
            if interactive {
                ui::out("\n");
            }
            return Ok(0);
        };
        match entry.trim() {
            "" => {}
            ":quit" | ":q" | ":exit" | ":keluar" => return Ok(0),
            ":help" | ":h" | ":bantuan" => ui::outln(&help()),
            ":reset" | ":ulang" => {
                session.entries.clear();
                ui::outln(&tr!("session cleared", "sesi dikosongkan"));
            }
            ":list" | ":daftar" => {
                for entry in &session.entries {
                    ui::outln(entry.text.trim_end());
                }
            }
            command if command.starts_with(':') => {
                ui::error(&tr!("unknown command {command}; try :help", "perintah {command} tidak dikenal; coba :help"));
            }
            _ => session.enter(entry),
        }
    }
}

fn help() -> String {
    tr!(
        "Type statements or expressions; the value of an expression is printed.\n\
         A line ending in `:` or an open bracket continues; an empty line ends a block.\n\
         \x20 :list    show the session\n\
         \x20 :reset   forget everything\n\
         \x20 :quit    leave (also Ctrl+D)\n\
         The whole session runs again for each entry, so effects on files happen again.",
        "Ketik pernyataan atau ekspresi; nilai ekspresi akan dicetak.\n\
         Baris yang berakhir dengan `:` atau kurung terbuka berlanjut; baris kosong mengakhiri blok.\n\
         \x20 :list    tampilkan sesi\n\
         \x20 :reset   lupakan semuanya\n\
         \x20 :quit    keluar (juga Ctrl+D)\n\
         Seluruh sesi dijalankan ulang untuk setiap entri, jadi efek pada berkas terjadi lagi."
    )
}

/// Reads one statement, which may span lines. None at the end of the input.
fn read_entry(input: &mut impl BufRead, interactive: bool) -> Option<String> {
    let mut text = String::new();
    loop {
        if interactive {
            ui::out(if text.is_empty() { ">>> " } else { "... " });
        }
        let mut line = String::new();
        let read = input.read_line(&mut line).unwrap_or(0);
        if read == 0 {
            return (!text.trim().is_empty()).then_some(text);
        }
        let blank = line.trim().is_empty();
        text.push_str(&line);
        match shape(&text) {
            Shape::Complete => return Some(text),
            Shape::Block if blank => return Some(text),
            Shape::Block | Shape::Open => {}
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Shape {
    Complete,
    /// An indented block; ends with an empty line.
    Block,
    /// Inside brackets or a long string, or a line that must go on.
    Open,
}

fn shape(text: &str) -> Shape {
    let mut depth = 0i32;
    let mut last = ' ';
    let mut block = text.trim_start().starts_with('@');
    let mut rest = text.chars().peekable();
    let mut previous = '\n';
    while let Some(c) = rest.next() {
        match c {
            '"' | '\'' => {
                let raw = previous == 'r';
                let mut quotes = 1;
                while quotes < 3 && rest.peek() == Some(&c) {
                    rest.next();
                    quotes += 1;
                }
                if quotes == 2 {
                    last = c; // empty string
                    previous = c;
                    continue;
                }
                let mut run = 0;
                loop {
                    match rest.next() {
                        None if quotes == 3 => return Shape::Open,
                        // The parser reports the missing quote.
                        None => return Shape::Complete,
                        Some('\n') if quotes == 1 => return Shape::Complete,
                        Some('\\') if !raw => {
                            rest.next();
                            run = 0;
                        }
                        Some(d) if d == c => {
                            run += 1;
                            if run == quotes {
                                break;
                            }
                        }
                        Some(_) => run = 0,
                    }
                }
                last = c;
            }
            '#' => while rest.next_if(|c| *c != '\n').is_some() {},
            '/' if rest.peek() == Some(&'/') => while rest.next_if(|c| *c != '\n').is_some() {},
            '(' | '[' | '{' => {
                depth += 1;
                last = c;
            }
            ')' | ']' | '}' => {
                depth -= 1;
                last = c;
            }
            '\n' => {
                if last == ':' && depth <= 0 {
                    block = true;
                }
                if last == '\\' {
                    if rest.peek().is_none() {
                        return Shape::Open;
                    }
                }
            }
            c if !c.is_whitespace() => last = c,
            _ => {}
        }
        previous = c;
    }
    if depth > 0 {
        Shape::Open
    } else if block {
        Shape::Block
    } else {
        Shape::Complete
    }
}

impl Session {
    fn enter(&mut self, text: String) {
        let mut map = SourceMap::new();
        let file = map.add("<repl>", text.clone());
        let (module, diags) = front::parse(&map, file, self.opts.dialect.as_deref());
        if diags.iter().any(Diag::is_error) {
            ui::err(&front::render_all(&map, &diags, ui::stderr_color()));
            return;
        }
        let defines: Vec<String> = symbols::of_module(&module)
            .into_iter()
            .filter(|s| !matches!(s.kind, symbols::Kind::Variable | symbols::Kind::Constant))
            .map(|s| s.name)
            .collect();
        // A single expression is shown, unless it is none or a call that prints on its own.
        let shown = match module.body.as_slice() {
            [stmt] => match &stmt.kind {
                StmtKind::Expr(e) if !is_print(&e.kind) => {
                    text.get(e.span.lo as usize..e.span.hi as usize).map(|source| {
                        format!("__shown = repr({source})\nif __shown != \"none\": print(__shown)\n")
                    })
                }
                _ => None,
            },
            _ => None,
        };
        let kept: Vec<usize> = (0..self.entries.len())
            .filter(|&i| {
                let old = &self.entries[i].defines;
                old.is_empty() || !old.iter().all(|name| defines.contains(name))
            })
            .collect();
        let before: String = kept.iter().map(|&i| self.entries[i].text.as_str()).collect();
        // Calls without a result have nothing to show, then the entry itself is compiled.
        let attempt = shown.map(|code| self.compile(&before, &code).0).filter(|unit| unit.program.is_some());
        let unit = match attempt {
            Some(unit) => unit,
            None => {
                let (unit, before, entry) = self.compile(&before, &text);
                let own: Vec<Diag> = unit.diags.iter().filter(|d| d.is_error() || is_new(d, &unit.map, &before)).cloned().collect();
                ui::err(&render_relative(&unit.map, &own, &before, &entry));
                if unit.program.is_none() {
                    return;
                }
                unit
            }
        };
        if self.execute(&unit) == Some(0) {
            let mut index = 0;
            self.entries.retain(|_| {
                index += 1;
                kept.contains(&(index - 1))
            });
            self.entries.push(Entry { text, defines });
        }
    }

    /// Also returns the texts that were compiled in the end: `with_types` may have changed them.
    fn compile(&self, before: &str, entry: &str) -> (Unit, String, String) {
        let target = self.kind.sema_target(&self.opts);
        let (mut before, mut entry) = (before.to_string(), entry.to_string());
        loop {
            let text = format!("{before}{}{entry}", marker_code());
            let unit = front::analyse_entry(Path::new("<repl>"), text, target, self.opts.dialect.as_deref(), DiskLoader::default());
            match with_types(&before, &entry, &unit.diags) {
                // There is no place for a type in `a, b = none, none` or behind another one.
                Some(typed) if self.parses(&typed.0) && self.parses(&typed.1) => (before, entry) = typed,
                _ => return (unit, before, entry),
            }
        }
    }

    fn parses(&self, text: &str) -> bool {
        let mut map = SourceMap::new();
        let file = map.add("<repl>", text);
        !front::parse(&map, file, self.opts.dialect.as_deref()).1.iter().any(Diag::is_error)
    }

    /// Runs the session and passes on what comes after the marker. Returns the exit status.
    fn execute(&self, unit: &Unit) -> Option<i32> {
        let runnable = run::prepare(unit, &self.kind, self.opts.mode.unwrap_or(Mode::Quick), &self.opts).ok()?;
        let mut cmd = runnable.command(&[]);
        cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
        let mut child = match cmd.spawn() {
            Ok(child) => child,
            Err(e) => {
                ui::error(&e.to_string());
                return None;
            }
        };
        let (stdout, stderr) = (child.stdout.take(), child.stderr.take());
        let errors = std::thread::Builder::new()
            .stack_size(STACK.min(1 << 20))
            .spawn(move || stderr.map(|s| after_marker(s, std::io::stderr())))
            .ok();
        if let Some(stdout) = stdout {
            after_marker(stdout, std::io::stdout());
        }
        if let Some(errors) = errors {
            let _ = errors.join();
        }
        child.wait().ok().map(proc::status_code)
    }
}

/// After `xs = []` alone the type of the elements is open. A later entry will tell; until then the type that the error
/// message proposes counts. Returns the texts with these types, or None when there are none to write.
fn with_types(before: &str, entry: &str, diags: &[Diag]) -> Option<(String, String)> {
    let start = before.len() + marker_code().len();
    let errors = || diags.iter().filter(|d| d.is_error());
    // Next to other mistakes the entry stays as it is, because the messages show it.
    let only_open = errors().all(|d| proposed_type(d).is_some());
    let mut found: Vec<(usize, &str)> = errors()
        .filter(|d| d.span.file == FileId(0) && (only_open || (d.span.hi as usize) <= before.len()))
        .filter_map(|d| Some((d.span.hi as usize, proposed_type(d)?)))
        .collect();
    found.sort_unstable();
    found.dedup();
    let (mut before, mut entry) = (before.to_string(), entry.to_string());
    // From the end, so that the other places stay right.
    for (at, ty) in found.iter().rev() {
        let (text, at) = if *at <= start { (&mut before, *at) } else { (&mut entry, at - start) };
        text.insert_str(at, &format!(": {ty}"));
    }
    (!found.is_empty()).then_some((before, entry))
}

/// `list[int]` when the error says that the type of a variable is open and proposes `xs: list[int] = []`.
fn proposed_type(d: &Diag) -> Option<&str> {
    let open = d.msg.en.starts_with("the type of `") && d.msg.en.contains("is not known (`");
    let example = d.help.as_ref().filter(|_| open)?.en.split('`').nth(1)?;
    example.split_once(": ")?.1.split(" = ").next()
}

fn marker_code() -> String {
    "print(\"\\x01wear-repl\\x01\"); eprint(\"\\x01wear-repl\\x01\")\n".to_string()
}

fn is_print(e: &ExprKind) -> bool {
    let ExprKind::Call { callee, .. } = e else { return false };
    matches!(&callee.kind, ExprKind::Name(name) if matches!(&**name, "print" | "eprint" | "cetak"))
}

/// Copies `source` to `target` from the line after the marker on.
fn after_marker(mut source: impl Read, mut target: impl Write) {
    let mark = format!("{MARK}\n").into_bytes();
    let mut held: Vec<u8> = vec![];
    let mut found = false;
    let mut buffer = [0u8; 8192];
    loop {
        let n = match source.read(&mut buffer) {
            Ok(0) | Err(_) => break,
            Ok(n) => n,
        };
        if found {
            let _ = target.write_all(&buffer[..n]).and_then(|_| target.flush());
            continue;
        }
        held.extend_from_slice(&buffer[..n]);
        if let Some(at) = held.windows(mark.len()).position(|w| w == mark) {
            found = true;
            let _ = target.write_all(&held[at + mark.len()..]).and_then(|_| target.flush());
            held.clear();
        }
    }
    if !found {
        // The session failed before it reached the new entry; show everything there is.
        let _ = target.write_all(&held);
    }
}

fn is_new(diag: &Diag, map: &SourceMap, before: &str) -> bool {
    !map.files.is_empty() && diag.span.file == FileId(0) && diag.span.lo as usize >= before.len()
}

/// Renders diagnostics with line numbers that count from the start of the entry.
fn render_relative(map: &SourceMap, diags: &[Diag], before: &str, entry: &str) -> String {
    let mut map = map.clone();
    let start = (before.len() + marker_code().len()) as u32;
    let own = map.add("<repl>", entry);
    let shift = |span: &mut wear_syntax::source::Span| {
        if span.file == FileId(0) && span.lo >= start {
            *span = wear_syntax::source::Span { file: own, lo: span.lo - start, hi: span.hi.max(span.lo) - start };
        }
    };
    let diags: Vec<Diag> = diags
        .iter()
        .cloned()
        .map(|mut d| {
            shift(&mut d.span);
            d.notes.iter_mut().for_each(|(span, _)| shift(span));
            d
        })
        .collect();
    front::render_all(&map, &diags, ui::stderr_color())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entries_end_where_they_should() {
        for text in ["x = 1\n", "print(\"a:\")\n", "s = 'it\\'s ('\n", "f(1) # (\n", "\"\"\"a\nb\"\"\"\n", "x = \"\"\n", "s = \"abc\n"] {
            assert_eq!(shape(text), Shape::Complete, "{text:?}");
        }
        for text in ["def f():\n", "if x: # c\n", "def f():\n    return 1\n", "@static\n"] {
            assert_eq!(shape(text), Shape::Block, "{text:?}");
        }
        for text in ["f(1,\n", "if (x) {\n", "x = \"\"\"abc\n", "x = [1, 2,\n", "x = 1 + \\\n"] {
            assert_eq!(shape(text), Shape::Open, "{text:?}");
        }
        assert_eq!(shape("if (x) {\n print(1)\n}\n"), Shape::Complete);
    }

    #[test]
    fn output_before_the_marker_is_dropped() {
        let mut out = vec![];
        after_marker(format!("old\n{MARK}\nnew\n").as_bytes(), &mut out);
        assert_eq!(out, b"new\n");
        let mut out = vec![];
        after_marker(&b"only"[..], &mut out);
        assert_eq!(out, b"only");
    }
}
