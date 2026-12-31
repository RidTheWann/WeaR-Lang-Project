//! `wear lsp`: a language server that speaks the Language Server Protocol over stdin and stdout.

use crate::args::Opts;
use crate::builtins::{self, Doc};
use crate::front::{self, DiskLoader};
use crate::json::Json;
use crate::symbols::{self, Symbol};
use crate::ui::{self, tr};
use std::collections::{BTreeSet, HashMap};
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::Duration;
use wear_sema::Target;
use wear_syntax::diag::{Diag, Lang, Severity};
use wear_syntax::dialect;
use wear_syntax::source::{SourceMap, Span};

/// Pause in typing after which the file is checked again.
const QUIET: Duration = Duration::from_millis(120);
const MAX_MESSAGE: usize = 64 << 20;

const INVALID_PARAMS: i32 = -32602;
const METHOD_NOT_FOUND: i32 = -32601;

struct Document {
    text: String,
    path: PathBuf,
    /// Changed since the last check.
    dirty: bool,
}

struct Server {
    docs: HashMap<String, Document>,
    dialect: Option<String>,
    target: Option<Target>,
    shutdown: bool,
}

pub fn lsp(opts: &Opts) -> Result<i32, i32> {
    let (send, receive) = mpsc::channel();
    std::thread::spawn(move || {
        let mut input = std::io::stdin().lock();
        while let Some(message) = read_message(&mut input) {
            if send.send(message).is_err() {
                break;
            }
        }
    });
    let mut server = Server { docs: HashMap::new(), dialect: opts.dialect.clone(), target: None, shutdown: false };
    loop {
        let dirty = server.docs.values().any(|d| d.dirty);
        let next = if dirty {
            receive.recv_timeout(QUIET)
        } else {
            receive.recv().map_err(|_| mpsc::RecvTimeoutError::Disconnected)
        };
        match next {
            Ok(message) => {
                if message.get("method").and_then(Json::as_str) == Some("exit") {
                    return if server.shutdown { Ok(0) } else { Err(1) };
                }
                server.handle(&message);
            }
            Err(mpsc::RecvTimeoutError::Timeout) => server.check_dirty(),
            Err(mpsc::RecvTimeoutError::Disconnected) => return Ok(0),
        }
    }
}

fn read_message(input: &mut impl BufRead) -> Option<Json> {
    loop {
        let mut length = None;
        loop {
            let mut line = String::new();
            if input.read_line(&mut line).ok()? == 0 {
                return None;
            }
            let line = line.trim_end();
            if line.is_empty() {
                break;
            }
            if let Some((name, value)) = line.split_once(':') {
                if name.eq_ignore_ascii_case("content-length") {
                    length = value.trim().parse::<usize>().ok().filter(|n| *n <= MAX_MESSAGE);
                }
            }
        }
        // Without a length there is no way to find the next message.
        let mut body = vec![0; length?];
        input.read_exact(&mut body).ok()?;
        match Json::parse(&String::from_utf8_lossy(&body)) {
            Ok(message) => return Some(message),
            Err(e) => ui::err(&format!("wear lsp: bad message: {e}\n")),
        }
    }
}

fn send(message: Json) {
    let body = message.to_string();
    let mut out = std::io::stdout().lock();
    let done = write!(out, "Content-Length: {}\r\n\r\n{body}", body.len()).and_then(|_| out.flush());
    if done.is_err() {
        // The editor is gone.
        std::process::exit(0);
    }
}

fn notify(method: &str, params: Json) {
    send(Json::obj([("jsonrpc", Json::str("2.0")), ("method", Json::str(method)), ("params", params)]));
}

/// The compiler must not take the server down with it.
fn guarded<T>(work: impl FnOnce() -> T) -> Option<T> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(work)).ok()
}

impl Server {
    fn handle(&mut self, message: &Json) {
        let method = message.get("method").and_then(Json::as_str).unwrap_or("");
        let none = Json::Null;
        let params = message.get("params").unwrap_or(&none);
        let Some(id) = message.get("id") else {
            return self.notification(method, params);
        };
        if method.is_empty() {
            return; // a response; this server never asks anything
        }
        let result = guarded(|| self.request(method, params))
            .unwrap_or_else(|| Err((-32603, "internal error in the WeaR compiler".to_string())));
        let mut reply = vec![("jsonrpc".to_string(), Json::str("2.0")), ("id".to_string(), id.clone())];
        reply.push(match result {
            Ok(value) => ("result".to_string(), value),
            Err((code, text)) => {
                ("error".to_string(), Json::obj([("code", Json::Num(code as f64)), ("message", Json::Str(text))]))
            }
        });
        send(Json::Obj(reply));
    }

    fn notification(&mut self, method: &str, params: &Json) {
        let uri = params.at(&["textDocument", "uri"]).and_then(Json::as_str).unwrap_or("").to_string();
        match method {
            "textDocument/didOpen" => {
                let text = params.at(&["textDocument", "text"]).and_then(Json::as_str).unwrap_or("").to_string();
                let path = uri_to_path(&uri);
                self.docs.insert(uri, Document { text, path, dirty: true });
                self.check_dirty();
            }
            "textDocument/didChange" => {
                let changes = params.get("contentChanges").map(Json::as_arr).unwrap_or_default();
                if let Some(doc) = self.docs.get_mut(&uri) {
                    for change in changes {
                        let text = change.get("text").and_then(Json::as_str).unwrap_or("");
                        match change.get("range") {
                            Some(range) => {
                                let (lo, hi) = byte_range(&doc.text, range);
                                doc.text.replace_range(lo..hi, text);
                            }
                            None => doc.text = text.to_string(),
                        }
                    }
                    doc.dirty = true;
                }
            }
            "textDocument/didSave" => {
                // Other open files may import this one.
                self.docs.values_mut().for_each(|d| d.dirty = true);
            }
            "textDocument/didClose" => {
                self.docs.remove(&uri);
                publish(&uri, vec![]);
            }
            _ => {}
        }
    }

    fn request(&mut self, method: &str, params: &Json) -> Result<Json, (i32, String)> {
        match method {
            "initialize" => return Ok(self.initialize(params)),
            "shutdown" => {
                self.shutdown = true;
                return Ok(Json::Null);
            }
            _ => {}
        }
        let known = [
            "textDocument/formatting",
            "textDocument/documentSymbol",
            "textDocument/hover",
            "textDocument/definition",
            "textDocument/completion",
        ];
        if !known.contains(&method) {
            return Err((METHOD_NOT_FOUND, format!("unknown method {method}")));
        }
        let uri = params.at(&["textDocument", "uri"]).and_then(Json::as_str).unwrap_or("");
        let doc = self.docs.get(uri).ok_or((INVALID_PARAMS, format!("{uri} is not open")))?;
        let offset = params.get("position").map_or(0, |p| offset_at(&doc.text, p));
        Ok(match method {
            "textDocument/formatting" => format_document(&doc.text, self.dialect.as_deref()),
            "textDocument/documentSymbol" => {
                let symbols = self.symbols(&doc.text);
                Json::Arr(symbols.iter().map(|s| symbol_to_json(&doc.text, s)).collect())
            }
            "textDocument/hover" => self.hover(&doc.text, offset),
            "textDocument/definition" => {
                let word = word_at(&doc.text, offset).map_or("", |(lo, hi)| &doc.text[lo..hi]);
                let symbols = self.symbols(&doc.text);
                match find_symbol(&symbols, word) {
                    Some(s) => Json::obj([("uri", Json::str(uri)), ("range", range_of(&doc.text, s.name_span))]),
                    None => Json::Null,
                }
            }
            _ => self.completion(&doc.text, offset),
        })
    }

    fn initialize(&mut self, params: &Json) -> Json {
        let option = |name: &str| params.at(&["initializationOptions", name]).and_then(Json::as_str);
        if let Some(lang) = option("language").or(params.get("locale").and_then(Json::as_str)) {
            if let Some(lang) = ui::parse_lang(lang) {
                ui::set_lang(lang);
            }
        }
        self.target = match option("target") {
            Some("js" | "web") => Some(Target::Js),
            Some("wasm") => Some(Target::Wasm),
            Some("native") => Some(Target::Native),
            _ => None,
        };
        if let Some(name) = option("dialect") {
            self.dialect = Some(name.to_string());
        }
        let sync = Json::obj([
            ("openClose", Json::Bool(true)),
            ("change", Json::num(2)),
            ("save", Json::Bool(true)),
        ]);
        Json::obj([
            (
                "capabilities",
                Json::obj([
                    ("textDocumentSync", sync),
                    ("documentFormattingProvider", Json::Bool(true)),
                    ("documentSymbolProvider", Json::Bool(true)),
                    ("hoverProvider", Json::Bool(true)),
                    ("definitionProvider", Json::Bool(true)),
                    ("completionProvider", Json::obj([("triggerCharacters", Json::Arr(vec![Json::str(".")]))])),
                ]),
            ),
            (
                "serverInfo",
                Json::obj([("name", Json::str("wear")), ("version", Json::str(env!("CARGO_PKG_VERSION")))]),
            ),
        ])
    }

    fn check_dirty(&mut self) {
        let overlay: HashMap<PathBuf, String> = self
            .docs
            .values()
            .filter_map(|d| Some((d.path.canonicalize().ok()?, d.text.clone())))
            .collect();
        for (uri, doc) in self.docs.iter_mut().filter(|(_, d)| d.dirty) {
            doc.dirty = false;
            front::note_language(&doc.text);
            let target = self.target.unwrap_or_else(|| guess_target(&doc.text));
            let loader = DiskLoader { overlay: overlay.clone(), ..Default::default() };
            let dialect = self.dialect.as_deref();
            let unit = guarded(|| front::analyse(&doc.path, doc.text.clone(), target, dialect, loader));
            let diagnostics = match &unit {
                Some(unit) => unit.diags.iter().map(|d| diag_to_lsp(&unit.map, d, &doc.text)).collect(),
                None => vec![Json::obj([
                    ("range", range_of(&doc.text, Span::default())),
                    ("severity", Json::num(1)),
                    ("source", Json::str("wear")),
                    (
                        "message",
                        Json::Str(tr!(
                            "internal compiler error; please report it with this file",
                            "galat internal kompiler; mohon laporkan beserta berkas ini"
                        )),
                    ),
                ])],
            };
            publish(uri, diagnostics);
        }
    }

    fn symbols(&self, text: &str) -> Vec<Symbol> {
        let mut map = SourceMap::new();
        let file = map.add("", text);
        symbols::of_module(&front::parse(&map, file, self.dialect.as_deref()).0)
    }

    fn hover(&self, text: &str, offset: usize) -> Json {
        let Some((lo, hi)) = word_at(text, offset) else { return Json::Null };
        let word = &text[lo..hi];
        let after_dot = text[..lo].ends_with('.');
        let symbols = self.symbols(text);
        let describe = |doc: &Doc| {
            let what = if ui::lang() == Lang::Id { doc.id } else { doc.en };
            format!("```wear\n{}\n```\n{what}", doc.signature)
        };
        let markdown = if let Some(symbol) = find_symbol(&symbols, word) {
            let doc = symbol.doc.as_deref().unwrap_or("");
            format!("```wear\n{}\n```\n{doc}", header(text, symbol))
        } else if after_dot {
            match builtins::METHODS.iter().find(|m| m.name == word) {
                Some(doc) => describe(doc),
                None => return Json::Null,
            }
        } else if let Some(doc) = builtins::lookup(word) {
            describe(doc)
        } else {
            let extra = self.dialect.as_deref().and_then(dialect::find);
            let words = dialect::Words::new(extra);
            match words.keyword(word).and_then(|(kw, _)| builtins::keyword(kw.canonical())) {
                Some(doc) => describe(doc),
                None => return Json::Null,
            }
        };
        let contents = Json::obj([("kind", Json::str("markdown")), ("value", Json::Str(markdown))]);
        Json::obj([("contents", contents), ("range", range_of(text, Span::new(Default::default(), lo, hi)))])
    }

    fn completion(&self, text: &str, offset: usize) -> Json {
        const METHOD: usize = 2;
        const FUNCTION: usize = 3;
        const VARIABLE: usize = 6;
        const KEYWORD: usize = 14;
        const TYPE: usize = 25;
        let start = text[..offset].char_indices().rev().take_while(|(_, c)| is_word(*c)).last().map_or(offset, |(i, _)| i);
        let mut items: Vec<Json> = vec![];
        let mut seen = BTreeSet::new();
        let mut add = |name: &str, kind: usize, detail: &str| {
            if seen.insert(name.to_string()) {
                let mut item = vec![("label".to_string(), Json::str(name)), ("kind".to_string(), Json::num(kind))];
                if !detail.is_empty() {
                    item.push(("detail".into(), Json::str(detail)));
                }
                items.push(Json::Obj(item));
            }
        };
        let symbols = self.symbols(text);
        if text[..start].ends_with('.') {
            for symbol in &symbols {
                for child in &symbol.children {
                    add(&child.name, child.kind.completion(), &header(text, child));
                }
            }
            for doc in builtins::METHODS {
                add(doc.name, METHOD, doc.signature);
            }
        } else {
            for symbol in &symbols {
                add(&symbol.name, symbol.kind.completion(), &header(text, symbol));
            }
            for doc in builtins::FUNCTIONS {
                add(doc.name, FUNCTION, doc.signature);
            }
            for (alias, name) in builtins::ALIASES {
                add(alias, FUNCTION, builtins::lookup(name).map_or("", |d| d.signature));
            }
            for name in builtins::TYPES {
                add(name, TYPE, "");
            }
            let extra = self.dialect.as_deref().and_then(dialect::find);
            let mut keywords: Vec<&str> = dialect::Words::new(extra).iter().map(|(w, _)| w).collect();
            keywords.sort_unstable();
            for word in keywords.into_iter().filter(|w| w.starts_with(|c: char| c.is_alphabetic())) {
                add(word, KEYWORD, "");
            }
            // Local names, parameters and everything else that is written in the file.
            let current = &text[start..offset];
            for word in text.split(|c| !is_word(c)) {
                let is_name = word.chars().next().is_some_and(|c| !c.is_ascii_digit());
                if is_name && word != current && word.len() > 1 {
                    add(word, VARIABLE, "");
                }
            }
        }
        Json::obj([("isIncomplete", Json::Bool(false)), ("items", Json::Arr(items))])
    }
}

fn publish(uri: &str, diagnostics: Vec<Json>) {
    let params = Json::obj([("uri", Json::str(uri)), ("diagnostics", Json::Arr(diagnostics))]);
    notify("textDocument/publishDiagnostics", params);
}

/// Files that call JavaScript would be full of errors when checked for the native target.
fn guess_target(text: &str) -> Target {
    let has = |words: &[&str]| {
        text.lines().any(|l| words.iter().any(|w| l.trim_start().starts_with(w)))
    };
    // `import json, web`: the module can stand anywhere in the list.
    let imports_web = text.lines().any(|l| {
        let code = l.split('#').next().unwrap_or(l);
        let mut words = code.split(|c: char| !c.is_alphanumeric() && c != '_').filter(|w| !w.is_empty());
        match words.next() {
            Some("import" | "impor") => words.any(|w| w == "web"),
            Some("from" | "dari") => words.next() == Some("web"),
            _ => false,
        }
    });
    if (imports_web || has(&["extern js", "luar js"])) && !has(&["extern c", "luar c"]) {
        Target::Js
    } else {
        Target::Native
    }
}

impl symbols::Kind {
    /// `CompletionItemKind` of the protocol.
    fn completion(self) -> usize {
        use symbols::Kind::*;
        match self {
            Class => 7,
            Method => 2,
            Field => 5,
            Enum => 13,
            Function => 3,
            Variable => 6,
            Constant => 21,
            Variant => 20,
            Struct => 22,
            TypeAlias => 25,
        }
    }
}

fn find_symbol<'a>(symbols: &'a [Symbol], name: &str) -> Option<&'a Symbol> {
    symbols
        .iter()
        .find(|s| s.name == name)
        .or_else(|| symbols.iter().flat_map(|s| &s.children).find(|s| s.name == name))
}

/// First line of a declaration without the block opener. Lines with decorators come before it.
fn header(text: &str, symbol: &Symbol) -> String {
    let before = text.get(symbol.span.lo as usize..symbol.name_span.lo as usize).unwrap_or("");
    let start = symbol.span.lo as usize + before.rfind('\n').map_or(0, |i| i + 1);
    let line = text.get(start..symbol.span.hi as usize).unwrap_or("").lines().next().unwrap_or("").trim_start();
    line.trim_end().trim_end_matches(['{', ':']).trim_end().to_string()
}

fn symbol_to_json(text: &str, symbol: &Symbol) -> Json {
    Json::obj([
        ("name", Json::str(symbol.name.clone())),
        ("kind", Json::num(symbol.kind as usize)),
        ("range", range_of(text, symbol.span)),
        ("selectionRange", range_of(text, symbol.name_span)),
        ("children", Json::Arr(symbol.children.iter().map(|c| symbol_to_json(text, c)).collect())),
    ])
}

fn diag_to_lsp(map: &SourceMap, diag: &Diag, main_text: &str) -> Json {
    let lang = ui::lang();
    let main = wear_syntax::source::FileId(0);
    let mut message = diag.msg.get(lang).to_string();
    let range = if diag.span.file == main {
        range_of(main_text, diag.span)
    } else {
        // The error is in an imported file: show it at the import, with the place in the text.
        let (line, col) = map.line_col(diag.span.file, diag.span.lo);
        let path = &map.file(diag.span.file).path;
        message = format!("{path}:{line}:{col}: {message}");
        let stem = Path::new(path).file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        let at = main_text.lines().scan(0, |at, line| {
            let start = *at;
            *at += line.len() + 1;
            Some((start, line))
        });
        let import = at.into_iter().find(|(_, line)| {
            ["import", "impor", "from", "dari"].iter().any(|w| line.trim_start().starts_with(w)) && line.contains(&stem)
        });
        let (lo, hi) = import.map_or((0, 0), |(start, line)| (start, start + line.len()));
        range_of(main_text, Span::new(main, lo, hi.min(main_text.len())))
    };
    if let Some(help) = &diag.help {
        message += &tr!("\nhelp: {}", "\nsaran: {}", help.get(lang));
    }
    let notes = diag.notes.iter().map(|(span, msg)| {
        let path = &map.file(span.file).path;
        let text = if span.file == main { main_text } else { &map.file(span.file).text };
        let location = Json::obj([("uri", Json::Str(path_to_uri(path))), ("range", range_of(text, *span))]);
        Json::obj([("location", location), ("message", Json::str(msg.get(lang)))])
    });
    let severity = if diag.severity == Severity::Error { 1 } else { 2 };
    Json::obj([
        ("range", range),
        ("severity", Json::num(severity)),
        ("source", Json::str("wear")),
        ("message", Json::Str(message)),
        ("relatedInformation", Json::Arr(notes.collect())),
    ])
}

fn format_document(text: &str, dialect: Option<&str>) -> Json {
    // A file with syntax errors is left alone; the errors are visible anyway.
    match wear_syntax::fmt::format(text, &front::parse_options(dialect)) {
        Ok(new) if new != text => {
            let whole = Span::new(Default::default(), 0, text.len());
            Json::Arr(vec![Json::obj([("range", range_of(text, whole)), ("newText", Json::Str(new))])])
        }
        _ => Json::Arr(vec![]),
    }
}

// ----------------------------------------------------------------- positions
// The protocol counts lines from 0 and columns in UTF-16 units.

fn position_of(text: &str, offset: usize) -> Json {
    let mut offset = offset.min(text.len());
    while !text.is_char_boundary(offset) {
        offset -= 1;
    }
    let before = &text[..offset];
    let line_start = before.rfind('\n').map_or(0, |i| i + 1);
    let line = before.bytes().filter(|b| *b == b'\n').count();
    let character: usize = before[line_start..].chars().map(char::len_utf16).sum();
    Json::obj([("line", Json::num(line)), ("character", Json::num(character))])
}

fn range_of(text: &str, span: Span) -> Json {
    let end = position_of(text, span.hi.max(span.lo) as usize);
    Json::obj([("start", position_of(text, span.lo as usize)), ("end", end)])
}

fn offset_at(text: &str, position: &Json) -> usize {
    let line = position.get("line").and_then(Json::as_usize).unwrap_or(0);
    let mut units = position.get("character").and_then(Json::as_usize).unwrap_or(0);
    let mut start = 0;
    for _ in 0..line {
        match text[start..].find('\n') {
            Some(i) => start += i + 1,
            None => return text.len(),
        }
    }
    for (i, c) in text[start..].char_indices() {
        if units == 0 || c == '\n' || (c == '\r' && text[start + i..].starts_with("\r\n")) {
            return start + i;
        }
        units = units.saturating_sub(c.len_utf16());
    }
    text.len()
}

fn byte_range(text: &str, range: &Json) -> (usize, usize) {
    let at = |key: &str| range.get(key).map_or(0, |p| offset_at(text, p));
    let (start, end) = (at("start"), at("end"));
    (start, end.max(start))
}

fn is_word(c: char) -> bool {
    c == '_' || c.is_alphanumeric()
}

/// Byte range of the word that contains or touches `offset`.
fn word_at(text: &str, offset: usize) -> Option<(usize, usize)> {
    let lo = text[..offset].char_indices().rev().take_while(|(_, c)| is_word(*c)).last().map_or(offset, |(i, _)| i);
    let hi = text[offset..].char_indices().find(|(_, c)| !is_word(*c)).map_or(text.len(), |(i, _)| offset + i);
    (lo < hi).then_some((lo, hi))
}

fn uri_to_path(uri: &str) -> PathBuf {
    let Some(rest) = uri.strip_prefix("file://") else { return PathBuf::from(uri) };
    let mut bytes = vec![];
    let mut rest = rest.bytes();
    while let Some(b) = rest.next() {
        if b == b'%' {
            let digits: Vec<u8> = rest.by_ref().take(2).collect();
            let code = std::str::from_utf8(&digits).ok().and_then(|d| u8::from_str_radix(d, 16).ok());
            bytes.push(code.unwrap_or(b'%'));
        } else {
            bytes.push(b);
        }
    }
    let path = String::from_utf8_lossy(&bytes).into_owned();
    // `/C:/dir` on Windows.
    let drive = cfg!(windows) && path.as_bytes().get(2) == Some(&b':');
    PathBuf::from(if drive { path[1..].to_string() } else { path })
}

fn path_to_uri(path: &str) -> String {
    let full = Path::new(path).canonicalize().unwrap_or_else(|_| PathBuf::from(path));
    let mut uri = String::from("file://");
    let text = full.to_string_lossy().replace('\\', "/");
    if !text.starts_with('/') {
        uri.push('/');
    }
    for b in text.bytes() {
        if b.is_ascii_alphanumeric() || b"/-_.~:".contains(&b) {
            uri.push(b as char);
        } else {
            uri += &format!("%{b:02X}");
        }
    }
    uri
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pos(line: usize, character: usize) -> Json {
        Json::obj([("line", Json::num(line)), ("character", Json::num(character))])
    }

    #[test]
    fn utf16_positions() {
        let text = "a😀b\r\nç = 1\n";
        assert_eq!(offset_at(text, &pos(0, 3)), 5);
        assert_eq!(offset_at(text, &pos(0, 99)), 6);
        assert_eq!(offset_at(text, &pos(1, 1)), 10);
        assert_eq!(offset_at(text, &pos(9, 0)), text.len());
        assert_eq!(position_of(text, 5), pos(0, 3));
        assert_eq!(position_of(text, 10), pos(1, 1));
        assert_eq!(position_of(text, 9), pos(1, 0), "inside a character");
    }

    #[test]
    fn web_programs_are_checked_for_javascript() {
        for text in ["import web", "x = 1\nimport json, web as w", "dari web impor body", "extern js def f() = \"f\""] {
            assert_eq!(guess_target(text), Target::Js, "{text}");
        }
        for text in ["import json  # not web", "from game import web", "web = 1", "extern c def f()\nimport web"] {
            assert_eq!(guess_target(text), Target::Native, "{text}");
        }
    }

    #[test]
    fn words() {
        let text = "x.halo_dunia(1)";
        assert_eq!(word_at(text, 5), Some((2, 12)));
        assert_eq!(word_at(text, 12), Some((2, 12)));
        assert_eq!(word_at("a  b", 2), None);
    }

    #[test]
    fn uris() {
        assert_eq!(uri_to_path("file:///tmp/a%20b%C3%A9.wr"), PathBuf::from("/tmp/a bé.wr"));
        assert_eq!(path_to_uri("/no such/é.wr"), "file:///no%20such/%C3%A9.wr");
    }

    #[test]
    fn messages_are_framed_by_length() {
        let mut input: &[u8] = b"Content-Length: 8\r\nX: y\r\n\r\n{\"a\": 1}Content-Length: 2\r\n\r\n{}";
        assert_eq!(read_message(&mut input), Some(Json::obj([("a", Json::num(1))])));
        assert_eq!(read_message(&mut input), Some(Json::Obj(vec![])));
        assert_eq!(read_message(&mut input), None);
    }
}
