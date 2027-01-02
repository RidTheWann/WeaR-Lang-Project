//! `wear lsp`: a language server that speaks the Language Server Protocol over stdin and stdout.

use crate::args::Opts;
use crate::builtins::{self, Doc};
use crate::doc;
use crate::front::{self, DiskLoader};
use crate::json::Json;
use crate::members::{self, Files, Found, Library, Ty, World, MAIN};
use crate::names::{Use, What};
use crate::symbols::{self, Symbol};
use crate::ui::{self, tr};
use std::collections::{BTreeSet, HashMap};
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::Duration;
use wear_sema::{Target, Tests};
use wear_syntax::diag::{Diag, Lang, Severity};
use wear_syntax::dialect;
use wear_syntax::lexer;
use wear_syntax::source::{SourceMap, Span};
use wear_syntax::token::{FTok, Kw, Op, Spec, Tok, Token};

/// Pause in typing after which the file is checked again.
const QUIET: Duration = Duration::from_millis(120);
const MAX_MESSAGE: usize = 64 << 20;

/// Stands where the cursor is while completions are looked up: `math.` alone is not an expression.
const PLACEHOLDER: &str = "wr__";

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
    library: Library,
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
    let mut server = Server {
        docs: HashMap::new(),
        dialect: opts.dialect.clone(),
        target: None,
        library: Library::default(),
        shutdown: false,
    };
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
            "textDocument/semanticTokens/full",
            "textDocument/definition",
            "textDocument/completion",
        ];
        if !known.contains(&method) {
            return Err((METHOD_NOT_FOUND, format!("unknown method {method}")));
        }
        let uri = params.at(&["textDocument", "uri"]).and_then(Json::as_str).unwrap_or("");
        let doc = self.docs.get(uri).ok_or((INVALID_PARAMS, format!("{uri} is not open")))?;
        let (text, path) = (doc.text.clone(), doc.path.clone());
        let offset = params.get("position").map_or(0, |p| offset_at(&text, p));
        Ok(match method {
            "textDocument/formatting" => format_document(&text, self.dialect.as_deref()),
            "textDocument/documentSymbol" => {
                let mut map = SourceMap::new();
                let file = map.add("", text.as_str());
                let symbols = symbols::of_module(&front::parse(&map, file, self.dialect.as_deref()).0);
                Json::Arr(symbols.iter().map(|s| symbol_to_json(&text, s)).collect())
            }
            "textDocument/hover" => self.hover(&path, &text, offset),
            "textDocument/semanticTokens/full" => semantic_tokens(&text, self.dialect.as_deref()),
            "textDocument/definition" => {
                let files = self.files(&path, &text);
                definition(&World::new(&files), offset).map_or(Json::Null, |(file, span)| {
                    let to = &files.list[file];
                    let uri = if file == MAIN { uri.to_string() } else { path_to_uri(&to.path.to_string_lossy()) };
                    Json::obj([("uri", Json::Str(uri)), ("range", range_of(&to.text, span))])
                })
            }
            _ => self.completion(&path, &text, offset),
        })
    }

    /// The file with everything it imports, unsaved changes included.
    fn files(&mut self, path: &Path, text: &str) -> Files {
        let loader = DiskLoader { overlay: self.overlay(), main: path.to_path_buf(), ..Default::default() };
        Files::load(path, text, self.dialect.as_deref(), &loader, &mut self.library)
    }

    /// Texts of the open files, which may not be saved yet.
    fn overlay(&self) -> HashMap<PathBuf, String> {
        self.docs.values().filter_map(|d| Some((d.path.canonicalize().ok()?, d.text.clone()))).collect()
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
                    ("completionProvider", Json::obj([("triggerCharacters", Json::Arr(vec![Json::str("."), Json::str("|")]))])),
                    ("semanticTokensProvider", Json::obj([
                        ("legend", Json::obj([
                            ("tokenTypes", Json::Arr(vec![Json::str("keyword"), Json::str("operator")])),
                            ("tokenModifiers", Json::Arr(vec![])),
                        ])),
                        ("full", Json::Bool(true)),
                    ])),
                ]),
            ),
            (
                "serverInfo",
                Json::obj([("name", Json::str("wear")), ("version", Json::str(env!("CARGO_PKG_VERSION")))]),
            ),
        ])
    }

    fn check_dirty(&mut self) {
        let overlay = self.overlay();
        for (uri, doc) in self.docs.iter_mut().filter(|(_, d)| d.dirty) {
            doc.dirty = false;
            let dialect = self.dialect.as_deref();
            let target = self.target.unwrap_or_else(|| guess_target(&doc.text, dialect));
            let loader = DiskLoader { overlay: overlay.clone(), ..Default::default() };
            let unit = guarded(|| front::analyse(&doc.path, doc.text.clone(), target, dialect, loader, Tests::Check));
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

    fn hover(&mut self, path: &Path, text: &str, offset: usize) -> Json {
        let words = dialect::Words::new(file_dialect(text, self.dialect.as_deref()));
        let range = word_at(text, offset);
        let keyword = range.and_then(|(lo, hi)| words.keyword(&text[lo..hi]));
        if matches!(text.as_bytes().get(offset), Some(b'|' | b'>')) || matches!(keyword, Some((Kw::Test, _))) {
            for span in syntax_tokens(text, &words) {
                if (span.lo as usize..span.hi as usize).contains(&offset) {
                    let (code, help) = syntax_help(&text[span.lo as usize..span.hi as usize]);
                    return hover_text(text, span, &format!("```wear\n{code}\n```\n{help}"));
                }
            }
        }
        let Some((lo, hi)) = range else { return Json::Null };
        let word = &text[lo..hi];
        let files = self.files(path, text);
        let world = World::new(&files);
        let at = world.at(offset);
        let markdown = match &at {
            Some((Use::Import(path, i), _)) => world.module(&path[..=*i]).map(|m| about_module(&world, m)),
            Some((_, found)) if !found.is_empty() => match found[0].decl.what {
                What::Module { path, shown } => match world.module(&path[..shown]) {
                    Some(m) => Some(about_module(&world, m)),
                    None => Some(format!("```wear\nimport {}\n```", crate::names::dotted(path))),
                },
                _ => Some(describe(&world, found)),
            },
            // The type of the object is not known.
            Some((Use::Member(..), _)) if world.owner_at(offset).is_none() => match world.only_member(word) {
                Some(f) => Some(describe(&world, &[f])),
                None => builtins::METHODS.iter().find(|m| m.name == word).map(explain),
            },
            Some((Use::Name(name), _)) => builtins::lookup(name).map(explain),
            Some(_) => None,
            // Nothing in comments and strings.
            None => word_token(text, offset, &words).and(keyword).and_then(|(kw, _)| builtins::keyword(kw.canonical())).map(explain),
        };
        let Some(markdown) = markdown else { return Json::Null };
        hover_text(text, Span::new(Default::default(), lo, hi), &markdown)
    }

    fn completion(&mut self, path: &Path, text: &str, offset: usize) -> Json {
        const METHOD: usize = 2;
        const FUNCTION: usize = 3;
        const VARIABLE: usize = 6;
        const MODULE: usize = 9;
        const KEYWORD: usize = 14;
        const TYPE: usize = 25;
        let start = text[..offset].char_indices().rev().take_while(|(_, c)| is_word(*c)).last().map_or(offset, |(i, _)| i);
        let mut filled = format!("{}{PLACEHOLDER}{}", &text[..offset], &text[offset..]);
        let mut offset = offset;
        let extra = file_dialect(text, self.dialect.as_deref());
        let words = dialect::Words::new(extra);
        let after_dot = text[..start].ends_with('.');
        // Nothing in comments, strings and numbers such as `1.5`.
        let token = word_token(&filled, offset, &words);
        if text[..offset].ends_with('|') {
            // Replace the bar already typed. Do not offer a second bar after `||` or inside `|=`.
            let bar = token.as_ref().is_some_and(|(tokens, i)| *i > 0 && tokens[i - 1].is(Op::Pipe));
            if !bar || text[offset..].starts_with(['|', '=', '>']) {
                return completions(vec![]);
            }
            let span = Span::new(Default::default(), offset - 1, offset);
            return completions(vec![syntax_item("|>", Some(range_of(text, span)))]);
        }
        let wanted = token.as_ref().is_some_and(|(tokens, i)| !(after_dot && *i >= 2 && matches!(tokens[i - 2].kind, Tok::Int(_))));
        if !wanted {
            return completions(vec![]);
        }
        let mut files = self.files(path, &filled);
        if let (Some((tokens, i)), true) = (token, after_dot && World::new(&files).at(offset).is_none()) {
            // The statement around it is broken, by an open bracket for example: look at `a.b(c).` alone.
            (filled, offset) = alone(&filled, &tokens, i);
            files = self.files(path, &filled);
        }
        let world = World::new(&files);
        let mut items: Vec<Json> = vec![];
        let mut seen = BTreeSet::new();
        let mut add = |name: &str, kind: usize, detail: &str| {
            if !name.contains(PLACEHOLDER) && seen.insert(name.to_string()) {
                if kind == KEYWORD && matches!(words.keyword(name), Some((Kw::Test, _))) {
                    items.push(syntax_item(name, None));
                    return;
                }
                let mut item = vec![("label".to_string(), Json::str(name)), ("kind".to_string(), Json::num(kind))];
                if !detail.is_empty() {
                    item.push(("detail".into(), Json::str(detail)));
                }
                items.push(Json::Obj(item));
            }
        };
        if let Some((Use::Import(path, i), _)) = world.at(offset) {
            let before = crate::names::dotted(&path[..i]);
            for name in members::importable(&files.list[MAIN].path) {
                let rest = if i == 0 { Some(name.as_str()) } else { name.strip_prefix(&before).and_then(|n| n.strip_prefix('.')) };
                rest.into_iter().for_each(|n| add(n.split('.').next().unwrap_or(n), MODULE, ""));
            }
        } else if let Some(ty) = world.owner_at(offset) {
            for f in world.members(&ty).iter().filter(|f| offered(&world, Some(&ty), f)) {
                add(world.written(f), kind_of(f), &declaration(&world, f));
            }
        } else if after_dot {
            // The type of the object is not known: everything that it could be.
            for f in world.class_members().iter().filter(|f| offered(&world, None, f)) {
                add(world.written(f), kind_of(f), &declaration(&world, f));
            }
            for doc in builtins::METHODS {
                add(doc.name, METHOD, doc.signature);
            }
        } else {
            for f in world.visible(offset) {
                add(world.written(&f), kind_of(&f), &declaration(&world, &f));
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
            // Indonesian aliases come from the prelude in every dialect. The parser
            // recognizes the other localized names only in files that select them.
            if let Some(d) = extra {
                for (name, aliases) in &d.library {
                    let detail = builtins::lookup(name).map_or("", |doc| doc.signature);
                    for alias in aliases {
                        add(alias, FUNCTION, detail);
                    }
                }
            }
            let mut keywords: Vec<&str> = words.iter().map(|(w, _)| w).collect();
            keywords.sort_unstable();
            for word in keywords.into_iter().filter(|w| w.starts_with(|c: char| c.is_alphabetic())) {
                add(word, KEYWORD, "");
            }
            // Mistakes elsewhere can hide declarations: then every word of the file is offered.
            let words = if files.list[MAIN].broken { filled.as_str() } else { "" };
            for word in words.split(|c| !is_word(c)) {
                let is_name = word.chars().next().is_some_and(|c| !c.is_ascii_digit());
                if is_name && word.len() > 1 {
                    add(word, VARIABLE, "");
                }
            }
            if start == offset {
                items.push(syntax_item("|>", None));
            }
        }
        completions(items)
    }
}

/// Like the parser, use the server setting only for files without a directive.
fn file_dialect(text: &str, fallback: Option<&str>) -> Option<&'static dialect::Dialect> {
    lexer::directive(text).map(|(_, _, name)| name).or(fallback).and_then(dialect::find)
}

/// Use the same tokens for hover and highlighting, including expressions in formatted strings.
fn syntax_tokens(text: &str, words: &dialect::Words) -> Vec<Span> {
    fn parts(pieces: &[FTok], out: &mut Vec<Span>) {
        for piece in pieces {
            if let FTok::Expr { tokens, spec, .. } = piece {
                scan(tokens, out);
                if let Spec::Parts(nested) = spec {
                    parts(nested, out);
                }
            }
        }
    }
    fn scan(tokens: &[Token], out: &mut Vec<Span>) {
        for (i, t) in tokens.iter().enumerate() {
            // As in Parser::is_test, a test needs a string on the same line. `test()` is a call.
            let test = t.kw() == Some(Kw::Test)
                && (t.first || i == 0 || tokens[i - 1].is(Op::Semi))
                && tokens.get(i + 1).is_some_and(|n| !n.first && matches!(n.kind, Tok::Str(_) | Tok::FStr(_)));
            if t.is(Op::PipeTo) || test {
                out.push(Span { file: Default::default(), lo: t.lo, hi: t.hi });
            }
            if let Tok::FStr(pieces) = &t.kind {
                parts(pieces, out);
            }
        }
    }
    let mut out = vec![];
    scan(&lexer::lex(text, Default::default(), words).tokens, &mut out);
    out
}

fn semantic_tokens(text: &str, fallback: Option<&str>) -> Json {
    let words = dialect::Words::new(file_dialect(text, fallback));
    let mut data = vec![];
    let mut prev = 0;
    for span in syntax_tokens(text, &words) {
        // LSP positions are relative to the previous start, in UTF-16 units.
        let start = span.lo as usize;
        let between = &text[prev..start];
        let lines = between.bytes().filter(|b| *b == b'\n').count();
        let column = between.rsplit('\n').next().unwrap_or("").encode_utf16().count();
        let code = &text[start..span.hi as usize];
        let kind = usize::from(code == "|>"); // index in the legend
        data.extend([lines, column, code.encode_utf16().count(), kind, 0].map(Json::num));
        prev = start;
    }
    Json::obj([("data", Json::Arr(data))])
}

/// Show the test keyword as written in this file. Explanations follow the message language.
fn syntax_help(word: &str) -> (String, String) {
    if word == "|>" {
        ("x |> f".into(), tr!(
            "Passes the value on the left to the function on the right. `x |> f` calls `f(x)` and `x |> f(a)` calls `f(x, a)`. Use `x |> f(a, _)` to call `f(a, x)`. The built-in `map` takes the sequence second, so `xs |> map(f)` calls `map(f, xs)`.",
            "Meneruskan nilai di kiri ke fungsi di kanan. `x |> f` memanggil `f(x)` dan `x |> f(a)` memanggil `f(x, a)`. Gunakan `x |> f(a, _)` untuk memanggil `f(a, x)`. Fungsi bawaan `map` menerima deret sebagai argumen kedua, jadi `xs |> map(f)` memanggil `map(f, xs)`."
        ))
    } else {
        let name = if word == "uji" { "nama" } else { "name" };
        (format!("{word} \"{name}\":"), tr!(
            "Declares a named test at the top level of a file. Run it with `wear test`. The test is skipped by `wear run`.",
            "Mendefinisikan blok uji bernama di tingkat atas berkas. Jalankan dengan `wear test`. Perintah `wear run` melewati blok ini."
        ))
    }
}

fn hover_text(text: &str, span: Span, markdown: &str) -> Json {
    let contents = Json::obj([("kind", Json::str("markdown")), ("value", Json::str(markdown.trim_end()))]);
    Json::obj([("contents", contents), ("range", range_of(text, span))])
}

fn syntax_item(word: &str, replace: Option<Json>) -> Json {
    let (detail, help) = syntax_help(word);
    let kind = if word == "|>" { 24 } else { 14 }; // Operator or Keyword
    let mut item = vec![
        ("label".into(), Json::str(word)),
        ("kind".into(), Json::num(kind)),
        ("detail".into(), Json::Str(detail)),
        ("documentation".into(), Json::obj([("kind", Json::str("markdown")), ("value", Json::Str(help))])),
    ];
    if let Some(range) = replace {
        item.push(("textEdit".into(), Json::obj([("range", range), ("newText", Json::str(word))])));
    }
    Json::Obj(item)
}

fn completions(items: Vec<Json>) -> Json {
    Json::obj([("isIncomplete", Json::Bool(false)), ("items", Json::Arr(items))])
}

/// The word at `offset` as the compiler sees it, with the tokens around it. None inside comments and strings.
fn word_token(text: &str, offset: usize, words: &dialect::Words) -> Option<(Vec<Token>, usize)> {
    fn find(tokens: Vec<Token>, offset: usize) -> Option<(Vec<Token>, usize)> {
        let i = tokens.iter().position(|t| t.lo as usize <= offset && offset <= t.hi as usize && matches!(t.kind, Tok::Word { .. } | Tok::FStr(_)))?;
        let Tok::FStr(parts) = &tokens[i].kind else { return Some((tokens, i)) };
        parts.iter().find_map(|p| if let FTok::Expr { tokens, .. } = p { find(tokens.clone(), offset) } else { None })
    }
    find(lexer::lex(text, Default::default(), words).tokens, offset)
}

/// The text with nothing but the chain `a.b(c).name` in its line; `tokens[i]` is `name`. Also the new place of it.
fn alone(text: &str, tokens: &[Token], i: usize) -> (String, usize) {
    let mut first = i;
    while first > 0 {
        let before = &tokens[first - 1];
        if before.op().is_some_and(Op::is_closer) {
            let mut depth = 0;
            while first > 0 {
                first -= 1;
                let op = tokens[first].op();
                depth += op.is_some_and(Op::is_closer) as i32 - op.is_some_and(Op::is_opener) as i32;
                if depth == 0 {
                    break;
                }
            }
            // `(a + b).name`, `[1, 2].name`
            if first == 0 || !(tokens[first - 1].name().is_some() || tokens[first - 1].op().is_some_and(Op::is_closer)) {
                break;
            }
        } else if before.is(Op::Dot) || before.is(Op::Question) {
            first -= 1;
        } else if tokens[first].is(Op::Dot) || tokens[first].is(Op::Question) || tokens[first].op().is_some_and(Op::is_opener) {
            first -= 1;
            // The start of the chain, unless a dot comes before the word.
            if first == 0 || !tokens[first - 1].is(Op::Dot) {
                break;
            }
        } else {
            break;
        }
    }
    let (lo, at, hi) = (tokens[first].lo as usize, tokens[i].lo as usize, tokens[i].hi as usize);
    let line = text[..lo].rfind('\n').map_or(0, |i| i + 1);
    let end = text[hi..].find('\n').map_or(text.len(), |n| hi + n);
    let indent = text[line..].len() - text[line..].trim_start().len();
    let start = format!("{}{}", &text[..line + indent], &text[lo..at]);
    (format!("{start}{}{}", &text[at..hi], &text[end..]), start.len())
}

fn definition(world: &World, offset: usize) -> Option<(usize, Span)> {
    let (role, found) = world.at(offset)?;
    let found = match (&role, found.first()) {
        (Use::Import(path, i), _) => return world.module(&path[..=*i]).filter(|m| world.file(*m).std.is_none()).map(|m| (m, Span::default())),
        (_, Some(f)) => f.clone(),
        (Use::Member(_, name), None) if world.owner_at(offset).is_none() => world.only_member(name)?,
        _ => return None,
    };
    // `util` in `util.f()` means the file.
    if let What::Module { path, shown } = found.decl.what {
        if let Some(m) = world.module(&path[..shown]).filter(|m| world.file(*m).std.is_none()) {
            return Some((m, Span::default()));
        }
    }
    // The library is part of the compiler and no file that an editor could open.
    world.file(found.file).std.is_none().then_some((found.file, found.decl.at))
}

fn explain(doc: &Doc) -> String {
    let what = if ui::lang() == Lang::Id { doc.id } else { doc.en };
    format!("```wear\n{}\n```\n{what}", doc.signature)
}

fn about_module(world: &World, m: usize) -> String {
    let file = world.file(m);
    match &file.std {
        Some(name) => format!("```wear\nimport {name}\n```\n{}", doc::intro(&file.text).trim_end()),
        None => format!("`{}`", file.path.display()),
    }
}

/// Declaration and description for a hover.
fn describe<'a>(world: &World<'a>, found: &[Found<'a>]) -> String {
    const MOST: usize = 8;
    let first = &found[0];
    if world.file(first.file).std.as_deref() == Some("prelude") {
        // The short descriptions exist in both languages.
        let known = match first.owner {
            Some(_) => builtins::METHODS.iter().find(|m| m.name == first.decl.name),
            None => builtins::lookup(first.decl.name),
        };
        if let Some(doc) = known {
            return explain(doc);
        }
    }
    let code: Vec<String> = found.iter().take(MOST).map(|f| declaration(world, f)).collect();
    let mut out = format!("```wear\n{}\n```\n", code.join("\n"));
    if let Some(ty) = world.inferred(first) {
        let ty = world.show(&ty);
        out += &tr!("Type: `{ty}`\n\n", "Tipe: `{ty}`\n\n");
    }
    out + &found.iter().map(|f| description(world, f)).find(|d| !d.is_empty()).unwrap_or_default()
}

/// The declaration as it is written, without a body.
fn declaration(world: &World, f: &Found) -> String {
    let (text, at, whole) = (&world.file(f.file).text, f.decl.at, f.decl.whole);
    let own = text.get(at.lo as usize..at.hi as usize).unwrap_or("");
    let cut = |lo: u32, hi: u32| text.get(lo as usize..hi as usize).unwrap_or("");
    match f.decl.what {
        What::Func(_) | What::Class(_) | What::Enum(_) | What::Extern(_) => {
            let line = text[..at.lo as usize].rfind('\n').map_or(0, |i| i + 1);
            signature(text[line..].trim_start())
        }
        What::Own(..) | What::Generic => own.to_string(),
        What::Param(p) => {
            let stars = if p.star { "*" } else if p.rest { "**" } else { "" };
            format!("{stars}{}", cut(whole.lo, whole.hi))
        }
        // Names that `with` declares have the place of the opened value.
        _ if at.lo < whole.lo || at.hi > whole.hi => own.to_string(),
        _ => cut(whole.lo, whole.hi).lines().next().unwrap_or("").trim_end_matches([':', '{']).trim_end().to_string(),
    }
}

/// Everything up to the `:` or `{` in front of the body, or the `=` of an `extern`, in one line.
fn signature(text: &str) -> String {
    let mut depth = 0;
    let mut quote = None;
    let end = text.char_indices().find(|(_, c)| {
        match (quote, c) {
            (Some(q), c) if q == *c => quote = None,
            (Some(_), _) => {}
            (None, '"' | '\'') => quote = Some(*c),
            (None, ':' | '{' | '=' | '\n') if depth == 0 => return true,
            (None, '(' | '[' | '{') => depth += 1,
            (None, ')' | ']' | '}') => depth -= 1,
            _ => {}
        }
        false
    });
    let line = text[..end.map_or(text.len(), |e| e.0)].split_whitespace().collect::<Vec<_>>().join(" ");
    line.replace("( ", "(").replace(" )", ")")
}

/// The docstring, or the comment that belongs to the declaration.
fn description(world: &World, f: &Found) -> String {
    let doc = match f.decl.what {
        What::Func(d) => &d.doc,
        What::Class(d) => &d.doc,
        What::Enum(d) => &d.doc,
        What::Param(_) | What::Own(..) | What::Generic => return String::new(),
        _ => &None,
    };
    if let Some(doc) = doc {
        return doc.to_string();
    }
    let text = &world.file(f.file).text;
    let line = text[..f.decl.at.lo as usize].matches('\n').count();
    doc::about(&text.lines().collect::<Vec<_>>(), line).join("\n")
}

/// Whether a member is worth an entry behind the dot. `ty` is what stands before it.
fn offered(world: &World, ty: Option<&Ty>, f: &Found) -> bool {
    let hidden = f.decl.name.starts_with("__") || (f.decl.name.starts_with('_') && world.file(f.file).std.is_some());
    let fits = match (ty, &f.decl.what) {
        (Some(Ty::Of(..)), What::Variant) => false,
        (Some(Ty::Itself(..)), What::Field { default, .. }) => default.is_some(),
        _ => true,
    };
    !hidden && fits
}

/// `CompletionItemKind` of the protocol.
fn kind_of(f: &Found) -> usize {
    match f.decl.what {
        What::Func(_) if f.owner.is_some() => 2,
        What::Func(_) | What::Extern(_) | What::Alias(_) => 3,
        What::Field { .. } => 5,
        What::Class(c) => if c.is_struct { 22 } else { 7 },
        What::Module { .. } => 9,
        What::Enum(_) => 13,
        What::Variant => 20,
        What::Var { constant: true, .. } => 21,
        What::TypeAlias(_) | What::Generic => 25,
        What::Param(_) | What::Own(..) | What::Var { .. } | What::From(..) => 6,
    }
}

fn publish(uri: &str, diagnostics: Vec<Json>) {
    let params = Json::obj([("uri", Json::str(uri)), ("diagnostics", Json::Arr(diagnostics))]);
    notify("textDocument/publishDiagnostics", params);
}

/// Files that call JavaScript would be full of errors when checked for the native target.
fn guess_target(text: &str, fallback: Option<&str>) -> Target {
    let words = dialect::Words::new(file_dialect(text, fallback));
    let page = |part: &str| matches!(part.split_whitespace().next(), Some("web" | "gpu"));
    let mut target = Target::Native;
    for line in text.lines() {
        let code = line.split(['#', ';']).next().unwrap_or(line);
        let code = code.split_once("//").map_or(code, |(before, _)| before);
        let Some((head, rest)) = code.trim_start().split_once(char::is_whitespace) else { continue };
        match words.keyword(head).map(|(kw, _)| kw) {
            // `import json, gpu as g`: count module names, not their aliases.
            Some(Kw::Import) if rest.split(',').any(page) => target = Target::Js,
            Some(Kw::From) if page(rest) => target = Target::Js,
            Some(Kw::Extern) => match rest.split_whitespace().next() {
                Some("c") => return Target::Native,
                Some("js") => target = Target::Js,
                _ => {}
            },
            _ => {}
        }
    }
    target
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
        let name = |p: &Path| p.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        let mut stem = name(Path::new(path));
        if stem == "mod" || stem == "main" {
            // `import colors` reads `colors/mod.wr`.
            stem = Path::new(path).parent().map(name).unwrap_or_default();
        }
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
        for text in [
            "import web", "x = 1\nimport json, web as w", "dari web impor body", "extern js def f() = \"f\"",
            "import gpu", "impor math, gpu sebagai g", "dari gpu impor shader", "from gpu import open",
            "#lang es\nimportar gpu",
        ] {
            assert_eq!(guess_target(text, None), Target::Js, "{text}");
        }
        for text in [
            "import json  # not web", "from game import web", "web = 1", "extern c def f()\nimport web",
            "from math import gpu", "import math as gpu", "import math // graphics, gpu", "import gpu\nluar c fungsi f()",
        ] {
            assert_eq!(guess_target(text, None), Target::Native, "{text}");
        }
        assert_eq!(guess_target("importar gpu", Some("es")), Target::Js);
    }

    fn test_server() -> Server {
        Server {
            docs: HashMap::new(),
            dialect: Some("de".into()),
            target: None,
            library: Library::default(),
            shutdown: false,
        }
    }

    #[test]
    fn completion_and_hover_follow_the_file_dialect() {
        let mut server = test_server();
        let path = Path::new("main.wr");
        for (text, present, absent) in [
            ("#lang es\n", ["si", "imprimir"], ["wenn", "jika"]),
            ("", ["wenn", "ausgeben"], ["si", "imprimir"]),
            ("#!/usr/bin/env wear\n# bahasa: id\n", ["jika", "cetak"], ["wenn", "ausgeben"]),
            ("#lang en\n", ["if", "print"], ["jika", "wenn"]),
        ] {
            let result = server.completion(path, text, text.len());
            let items = result.get("items").unwrap().as_arr();
            let has = |name: &str| items.iter().any(|item| item.get("label").and_then(Json::as_str) == Some(name));
            for name in present { assert!(has(name), "missing {name} in {text:?}"); }
            for name in absent { assert!(!has(name), "unexpected {name} in {text:?}"); }
        }
        let text = "#lang es\nsi verdadero: imprimir(42)\n";
        for (word, signature) in [("si", "if condition:"), ("imprimir", "print(")] {
            let hover = server.hover(path, text, text.find(word).unwrap() + 1);
            let value = hover.at(&["contents", "value"]).and_then(Json::as_str).unwrap_or("");
            assert!(value.contains(signature), "{word}: {value}");
        }
    }

    #[test]
    fn named_tests_use_the_files_keywords_and_not_their_titles_as_completions() {
        let mut server = test_server();
        let path = Path::new("main.wr");
        for d in dialect::all() {
            let word = d.keyword(Kw::Test).unwrap();
            let text = format!("#lang {}\r\n{word} \"adds\":\r\n    assert 1 + 1 == 2\r\n", d.code);
            let hover = server.hover(path, &text, text.find('\n').unwrap() + 1);
            let help = hover.at(&["contents", "value"]).and_then(Json::as_str).unwrap();
            assert!(help.contains(&format!("{word} \"")) && help.contains("wear test"), "{help}");
            assert_eq!(hover.at(&["range", "end"]), Some(&pos(1, word.encode_utf16().count())));
            let result = server.completion(path, &text, text.len());
            let items = result.get("items").unwrap().as_arr();
            let item = |label: &str| items.iter().find(|i| i.get("label").and_then(Json::as_str) == Some(label));
            for keyword in [word, "test"] {
                let it = item(keyword).unwrap();
                assert_eq!(it.get("kind"), Some(&Json::num(14)));
                assert!(it.at(&["documentation", "value"]).and_then(Json::as_str).unwrap().contains("wear test"));
            }
            assert_eq!(item("uji").is_some(), word == "uji");
            assert!(item("\"adds\"").is_none());
            assert_eq!(item("|>").unwrap().get("kind"), Some(&Json::num(24)));
        }
    }

    #[test]
    fn pipe_hover_and_colors_share_lexer_ranges() {
        let mut server = test_server();
        let path = Path::new("main.wr");
        let text = "#lang id\r\nuji \"emoji 😀\":\r\n    y = \"😀\"|>len |>str\r\n    # a |>\r\n    z = f\"{1 |> str}\"\r\n";
        let data = semantic_tokens(text, Some("de"));
        let expected = [1, 0, 3, 0, 0, 1, 12, 2, 1, 0, 0, 6, 2, 1, 0, 2, 13, 2, 1, 0];
        assert_eq!(data.get("data").unwrap().as_arr(), expected.map(Json::num));
        for column in [12, 13] {
            let hover = server.hover(path, text, offset_at(text, &pos(2, column)));
            assert_eq!(hover.at(&["range", "start"]), Some(&pos(2, 12)));
            assert_eq!(hover.at(&["range", "end"]), Some(&pos(2, 14)));
            assert!(hover.at(&["contents", "value"]).and_then(Json::as_str).unwrap().contains("f(a, _)"));
        }
        let no = "#lang en\nuji 'other': pass\ntest = 42\nprint(test)\nobj.test('x')\n# test 'x'\nprint('|>')\ntest\n'x'\n";
        assert!(semantic_tokens(no, None).get("data").unwrap().as_arr().is_empty());
        assert_eq!(server.hover(path, no, no.find("|>").unwrap()), Json::Null);
        let local = "def test(): return 1\nprint(test())\n";
        let hover = server.hover(path, local, local.rfind("test").unwrap());
        assert!(hover.at(&["contents", "value"]).and_then(Json::as_str).unwrap().contains("def test()"));
    }

    #[test]
    fn pipe_completion_replaces_only_a_single_bar_in_code() {
        let mut server = test_server();
        let path = Path::new("main.wr");
        let text = "#lang en\r\n'😀' |";
        let result = server.completion(path, text, text.len());
        let [pipe] = result.get("items").unwrap().as_arr() else { panic!("{result}") };
        assert_eq!(pipe.get("label"), Some(&Json::str("|>")));
        assert_eq!(pipe.at(&["textEdit", "range", "start"]), Some(&pos(1, 5)));
        assert_eq!(pipe.at(&["textEdit", "range", "end"]), Some(&pos(1, 6)));
        assert_eq!(pipe.at(&["textEdit", "newText"]), Some(&Json::str("|>")));
        for text in ["a ||", "a |= 3", "a |> f", "# |", "'|'", "/* | */"] {
            let result = server.completion(path, text, text.rfind('|').unwrap() + 1);
            assert!(result.get("items").unwrap().as_arr().is_empty(), "{text}");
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
    fn signatures() {
        assert_eq!(signature("def f(a: int, s: str = \"):\"): return 1\n"), "def f(a: int, s: str = \"):\")");
        assert_eq!(signature("def f(\n    a: int,\n    b) -> int {\n"), "def f(a: int, b) -> int");
        assert_eq!(signature("extern js def g(x: int) = \"(x) => x\"\n"), "extern js def g(x: int)");
    }

    #[test]
    fn chains_alone() {
        let words = dialect::Words::new(None);
        for (text, chain) in [
            ("x = 1\n    print((self.go(1, 2).N\ny = 2", "    self.go(1, 2).N"),
            ("if a + b.c[0](1)(2).N", "b.c[0](1)(2).N"),
            ("f('a, b'.N", "'a, b'.N"),
            ("f((a + b).N", "(a + b).N"),
            ("(a.N", "a.N"),
            ("print([1, 2].N", "[1, 2].N"),
        ] {
            let (tokens, i) = word_token(text, text.find('N').unwrap(), &words).unwrap();
            let (all, at) = alone(text, &tokens, i);
            let line = all.lines().find(|l| l.contains('N')).unwrap();
            assert_eq!((line, &all[at..at + 1]), (chain, "N"));
        }
        assert!(word_token("# N", 2, &words).is_none());
        assert!(word_token("'N'", 1, &words).is_none());
        assert!(word_token("f'{N}'", 3, &words).is_some());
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
