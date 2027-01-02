//! Rewrites a source file from one human-language dialect into another.
//!
//! Only words that the parser used as keywords or library names are replaced, so strings, comments,
//! layout and names chosen by the user stay as they are. Afterwards both versions must have the same
//! syntax tree.

use crate::ast::Module;
use crate::diag::Diag;
use crate::dialect::{self, Dialect};
use crate::lexer;
use crate::parser::{parse_source, ParseOptions, Parsed, Use, UseKind, Wanted};
use crate::source::{FileId, Span};
use crate::token::{FTok, Kw, Spec, Tok, Token};

/// Translates `text` into the dialect `to`. `from` is the extra dialect the file is written in; it
/// is not needed for English, Indonesian and files with a `#lang` line.
pub fn translate(text: &str, from: Option<&str>, to: &str) -> Result<String, Vec<Diag>> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let Some(target) = dialect::find(to) else {
        let codes = dialect::codes();
        return Err(vec![Diag::error(
            Span::default(),
            format!("there is no dialect `{to}`"),
            format!("tidak ada dialek `{to}`"),
        )
        .help(format!("available: {codes}"), format!("yang tersedia: {codes}"))]);
    };
    // The names of the default dialects need no option.
    let from = from.filter(|f| !dialect::find(f).is_some_and(|d| matches!(d.code.as_str(), "en" | "id")));
    let opts = ParseOptions { dialect: from.map(str::to_string), ..Default::default() };
    let source = parse_source(text, FileId(0), &opts, Wanted::Names);
    if source.has_errors() {
        return Err(source.diags);
    }
    let source_dialect = lexer::directive(text).map(|d| d.2).or(from).and_then(dialect::find);
    let edits = edits(text, &source, source_dialect, target).map_err(|d| vec![d])?;
    let default = matches!(target.code.as_str(), "en" | "id");
    let plain = apply(text, &edits, if default { None } else { Some(target) });
    let mut problem = match verify(text, &source, source_dialect, &plain) {
        Ok(()) => return Ok(plain),
        Err(d) => d,
    };
    if default {
        // An identifier may be a keyword of the other default language; naming the language in the
        // file switches that one off.
        let named = apply(text, &edits, Some(target));
        match verify(text, &source, source_dialect, &named) {
            Ok(()) => return Ok(named),
            Err(d) => problem = d,
        }
    }
    let code = &target.code;
    let clash = clashes(&source, target);
    if let Some((span, name)) = clash {
        return Err(vec![Diag::error(
            span,
            format!("`{name}` is a keyword in the dialect `{code}`"),
            format!("`{name}` adalah kata kunci dalam dialek `{code}`"),
        )
        .help("rename it before translating the file", "ganti namanya sebelum menerjemahkan berkas")]);
    }
    let mut fixed = vec![];
    fixed_text(&source.tokens, &mut fixed);
    let word = |u: &&Use| matches!(u.kind, UseKind::Kw(_) | UseKind::IsNot) && fixed.iter().any(|f| f.0 <= u.lo && u.lo < f.1);
    if let Some(u) = source.uses.iter().find(word) {
        let word = &text[u.lo as usize..u.hi as usize];
        problem = Diag::error(
            Span { file: FileId(0), lo: u.lo, hi: u.hi },
            format!("`{word}` in `{{...=}}` cannot be translated: the program prints this text"),
            format!("`{word}` di dalam `{{...=}}` tidak bisa diterjemahkan: program mencetak teks ini"),
        )
        .help("write the text in front of the braces: `x = {x}`", "tulis teksnya di depan kurung kurawal: `x = {x}`");
    }
    Err(vec![problem])
}

/// Places of `{expr=}` in f-strings. Their source is part of what the program prints, so it stays as it is.
fn fixed_text(tokens: &[Token], out: &mut Vec<(u32, u32)>) {
    fn parts(ps: &[FTok], out: &mut Vec<(u32, u32)>) {
        for p in ps {
            let FTok::Expr { tokens, spec, shown } = p else { continue };
            match (shown, tokens.first(), tokens.last()) {
                (true, Some(a), Some(b)) => out.push((a.lo, b.hi)),
                _ => fixed_text(tokens, out),
            }
            if let Spec::Parts(ps) = spec {
                parts(ps, out);
            }
        }
    }
    for t in tokens {
        if let Tok::FStr(ps) = &t.kind {
            parts(ps, out);
        }
    }
}

/// Canonical name of a library function or type. The Indonesian names are declared by the standard
/// library and work in every dialect.
fn canonical_library(word: &str, active: Option<&'static Dialect>) -> Option<&'static str> {
    let known = || dialect::all().iter().flat_map(|d| &d.library).map(|(c, _)| c.as_str()).find(|c| *c == word);
    active
        .and_then(|d| d.library_canonical(word))
        .or_else(|| dialect::find("id").and_then(|d| d.library_canonical(word)))
        .or_else(known)
}

struct Edit {
    lo: usize,
    hi: usize,
    text: String,
}

fn captured(span: Span, word: &str, canonical: &str) -> Diag {
    Diag::error(
        span,
        format!("`{word}` cannot be translated because this file defines its own `{canonical}`"),
        format!("`{word}` tidak bisa diterjemahkan karena berkas ini mendefinisikan `{canonical}` sendiri"),
    )
    .help("rename that definition before translating the file", "ganti nama definisi itu sebelum menerjemahkan berkas")
}

fn edits(
    text: &str,
    source: &Parsed,
    from: Option<&'static Dialect>,
    to: &'static Dialect,
) -> Result<Vec<Edit>, Diag> {
    let mut clash = None;
    let mut out: Vec<Edit> = vec![];
    let mut last = 0;
    let mut uses = source.uses.clone();
    uses.sort_by_key(|u| u.lo);
    let mut fixed = vec![];
    fixed_text(&source.tokens, &mut fixed);
    for (i, u) in uses.iter().enumerate() {
        let (lo, mut hi) = (u.lo as usize, u.hi as usize);
        if lo < last {
            continue; // recorded twice when a statement was read again
        }
        if fixed.iter().any(|f| f.0 <= u.lo && u.lo < f.1) {
            continue;
        }
        // Indonesian says "is not" in one word.
        let negation = uses[i..].iter().find(|n| n.lo > u.lo).filter(|n| n.kind == UseKind::Kw(Kw::Not));
        if let (UseKind::Kw(Kw::Is), "id", Some(not)) = (u.kind, to.code.as_str(), negation) {
            if text[hi..not.lo as usize].trim().is_empty() {
                hi = not.hi as usize;
                last = hi;
                out.push(Edit { lo, hi, text: "bukan".to_string() });
                continue;
            }
        }
        last = hi;
        let word = &text[lo..hi];
        let name = |kw: Kw| to.keyword(kw).unwrap_or(kw.canonical());
        let new = match u.kind {
            UseKind::IsNot if to.code == "id" => "bukan".to_string(),
            UseKind::IsNot => format!("{} {}", name(Kw::Is), name(Kw::Not)),
            UseKind::Kw(kw) => {
                // `True`, `function`, ... are fine as they are when the language stays the same.
                let keeps = to.keywords.iter().any(|(k, ws)| *k == kw && ws.iter().any(|w| w.text == word));
                if keeps || kw == Kw::Yield && word == "yield" && reads_as_name(text, lo, hi) {
                    continue;
                }
                name(kw).to_string()
            }
            UseKind::Name(scope) => {
                if source.is_bound(scope, word) {
                    continue;
                }
                let Some(canonical) = canonical_library(word, from) else { continue };
                // A name defined in the file would capture the new one.
                let free = |w: &&str| !source.is_bound(scope, w);
                let everywhere = dialect::find("id").and_then(|d| d.library_name(canonical));
                let names = [to.library_name(canonical), Some(canonical), everywhere];
                match names.into_iter().flatten().find(free) {
                    Some(w) => w.to_string(),
                    None => {
                        clash.get_or_insert_with(|| captured(Span::new(FileId(0), lo, hi), word, canonical));
                        continue;
                    }
                }
            }
        };
        if new != word {
            out.push(Edit { lo, hi, text: new });
        }
    }
    clash.map_or(Ok(out), Err)
}

/// `line = (yield)`, `x = yield (a, b)`: `hasilkan` would be a name there.
fn reads_as_name(text: &str, lo: usize, hi: usize) -> bool {
    let statement = matches!(text[..lo].trim_end_matches([' ', '\t']).chars().next_back(), None | Some('\n' | ':' | ';' | '{'));
    !statement && matches!(text[hi..].trim_start_matches([' ', '\t']).chars().next(), None | Some('\r' | '\n' | ')' | ']' | ',' | ';' | '}' | '#' | '(' | '['))
}

/// Applies the edits and makes the `#lang` line name `lang`.
fn apply(text: &str, edits: &[Edit], lang: Option<&Dialect>) -> String {
    let mut out = String::with_capacity(text.len() + 16);
    let mut at = 0;
    match (lexer::directive(text), lang) {
        (Some((lo, hi, _)), Some(d)) => {
            out.push_str(&text[..lo]);
            out.push_str(&d.code);
            at = hi;
        }
        (Some((_, hi, _)), None) => {
            // The default needs no line; remove it together with its line break.
            let start = text[..hi].rfind('\n').map_or(0, |i| i + 1);
            out.push_str(&text[..start]);
            at = text[hi..].find('\n').map_or(text.len(), |i| hi + i + 1);
        }
        (None, Some(d)) => {
            if text.starts_with("#!") {
                at = text.find('\n').map_or(text.len(), |i| i + 1);
                out.push_str(&text[..at]);
                if !out.ends_with('\n') {
                    out.push('\n');
                }
            }
            let crlf = text.find('\n').is_some_and(|i| text[..i].ends_with('\r'));
            out.push_str(&format!("#lang {}{}", d.code, if crlf { "\r\n" } else { "\n" }));
        }
        (None, None) => {}
    }
    // Edits are sorted; none lies inside the `#lang` line, which is a comment.
    for e in edits {
        out.push_str(&text[at..e.lo]);
        out.push_str(&e.text);
        at = e.hi;
    }
    out.push_str(&text[at..]);
    out
}

fn verify(text: &str, source: &Parsed, from: Option<&'static Dialect>, result: &str) -> Result<(), Diag> {
    let again = parse_source(result, FileId(0), &ParseOptions::default(), Wanted::Names);
    let failed = |span: Span| {
        Diag::error(
            span,
            "this file cannot be translated without changing the program",
            "berkas ini tidak bisa diterjemahkan tanpa mengubah program",
        )
    };
    let to = lexer::directive(result).and_then(|d| dialect::find(d.2));
    if !again.has_errors() && neutral(text, source, from) == neutral(result, &again, to) {
        return Ok(());
    }
    // Both versions have the same number of tokens; show the first one that is read differently.
    let differs = source.tokens.iter().zip(&again.tokens).find(|(a, b)| {
        let hard = |t: &crate::token::Token| t.hard_kw();
        std::mem::discriminant(&a.kind) != std::mem::discriminant(&b.kind) || hard(a) != hard(b)
    });
    Err(failed(differs.map_or(Span::default(), |(a, _)| Span { file: FileId(0), lo: a.lo, hi: a.hi })))
}

/// The tree as text, without positions and with canonical library names.
fn neutral(text: &str, p: &Parsed, active: Option<&'static Dialect>) -> String {
    let mut names = p.uses.clone();
    names.sort_by_key(|u| u.lo);
    let mut uses = String::new();
    for u in names {
        if let UseKind::Name(scope) = u.kind {
            let word = &text[u.lo as usize..u.hi as usize];
            let bound = p.is_bound(scope, word);
            uses.push_str(if bound { word } else { canonical_library(word, active).unwrap_or(word) });
            uses.push(if bound { '!' } else { ' ' });
        }
    }
    format!("{}\n{uses}", strip(&p.module))
}

/// Debug form of the tree without spans. Names that come from the library are left out here, because
/// both languages may spell them differently; `neutral` compares them one by one.
pub(crate) fn strip(m: &Module) -> String {
    let text = format!("{:?}", m.body);
    let mut out = String::with_capacity(text.len() / 2);
    let mut rest = text.as_str();
    while let Some(i) = rest.find("Span { file: FileId(") {
        out.push_str(&rest[..i]);
        rest = &rest[i..];
        rest = rest.find('}').map_or("", |e| &rest[e + 1..]);
    }
    out.push_str(rest);
    let aliases = |w: &str| dialect::all().iter().find_map(|d| d.library_canonical(w));
    // Quoted words that some dialect uses for a library name.
    let mut neutral = String::with_capacity(out.len());
    let mut pieces = out.split('"');
    if let Some(p) = pieces.next() {
        neutral.push_str(p);
    }
    for p in pieces {
        neutral.push('"');
        neutral.push_str(aliases(p).unwrap_or(p));
    }
    neutral
}

/// An identifier of the file that the target language reserves, or else one that is also the word for
/// a keyword the file uses: `stop = 1` next to `break`, which is `stop` in Dutch.
fn clashes(p: &Parsed, to: &Dialect) -> Option<(Span, String)> {
    let find = |soft: bool| {
        p.tokens.iter().find_map(|t| {
            let name = t.name()?;
            if t.kw().is_some() {
                return None;
            }
            let reserved = to.keywords.iter().any(|(k, ws)| {
                ws.iter().any(|w| w.text == **name && w.soft == soft) && (!soft || p.tokens.iter().any(|t| t.kw() == Some(*k)))
            });
            reserved.then(|| (Span { file: FileId(0), lo: t.lo, hi: t.hi }, name.to_string()))
        })
    };
    find(false).or_else(|| find(true))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn to(text: &str, code: &str) -> String {
        match translate(text, None, code) {
            Ok(s) => s,
            Err(d) => panic!("{text}\n{d:?}"),
        }
    }
    fn fails(text: &str, code: &str) -> String {
        translate(text, None, code).expect_err("an error")[0].msg.en.clone()
    }

    #[test]
    fn keywords_and_library_names() {
        let id = "fungsi f(x) {\n    # jika\n    jika (panjang(x) > 1 dan benar) { cetak \"jika\", x }\n}\n";
        let en = "def f(x) {\n    # jika\n    if (len(x) > 1 and true) { print \"jika\", x }\n}\n";
        assert_eq!(to(id, "en"), en);
        assert_eq!(to(en, "id"), id);
        let es = to(id, "es");
        assert_eq!(
            es,
            "#lang es\nfunción f(x) {\n    # jika\n    si (longitud(x) > 1 y verdadero) { imprimir \"jika\", x }\n}\n"
        );
        assert_eq!(to(&es, "en"), en);
        assert_eq!(to(&es, "de"), to(id, "de"));
        assert_eq!(to(&es, "es"), es);
    }

    #[test]
    fn inside_f_strings() {
        assert_eq!(to("print(f\"if {len(x) if a else none:>3} {{if}}\")", "id"), "cetak(f\"if {panjang(x) jika a lainnya kosong:>3} {{if}}\")");
    }

    #[test]
    fn shown_expressions_stay() {
        // The text `len(xs)=` is part of what the program prints.
        assert_eq!(to("print(f\"{len(xs)=} {len(xs)}\")", "id"), "cetak(f\"{len(xs)=} {panjang(xs)}\")");
        assert_eq!(to("cetak(f\"{panjang(xs)=:>{len(x)}}\")", "en"), "print(f\"{panjang(xs)=:>{len(x)}}\")");
        assert_eq!(to("print(f\"{1 if a else none=}\")", "id"), "cetak(f\"{1 if a else none=}\")");
        assert!(fails("cetak(f\"{1 jika a lainnya 2=}\")", "es").contains("`jika` in `{...=}`"));
    }

    #[test]
    fn python_syntax() {
        let en = "@cache\ndef f(a, *args, sep=none): return [*args, sep]\nfor x in xs:\n    if (n := x) is not none: break\nelse:\n    print(*xs)\n\
                  try: f({**d})\nexcept (A, B) as e: raise C from none\nelse: pass\nmatch x:\n    case [a, *_] | {'k': a}: x = \"%d\" % a";
        let id = "@cache\nfungsi f(a, *args, sep=kosong): kembalikan [*args, sep]\nuntuk x dalam xs:\n    jika (n := x) bukan kosong: berhenti\nlainnya:\n    cetak(*xs)\n\
                  coba: f({**d})\ntangkap (A, B) sebagai e: lempar C dari kosong\nlainnya: lewati\ncocokkan x:\n    kasus [a, *_] | {'k': a}: x = \"%d\" % a";
        assert_eq!(to(en, "id"), id);
        assert_eq!(to(id, "en"), en);
    }

    #[test]
    fn waiting() {
        let en = "async def f(a):\n    async with a as b:\n        async for x in b:\n            print(await g(x))\n    return [await y for y in a]";
        let id = "asinkron fungsi f(a):\n    asinkron dengan a sebagai b:\n        asinkron untuk x dalam b:\n            cetak(tunggu g(x))\n    kembalikan [tunggu y untuk y dalam a]";
        assert_eq!(to(en, "id"), id);
        assert_eq!(to(id, "en"), en);
        for lang in ["es", "pt", "fr", "de", "ja", "jv", "ms", "nl"] {
            assert!(to(&to(en, lang), "en").ends_with(en), "{lang}");
        }
        assert_eq!(to("def f(tunggu): return tunggu + 1", "es"), "#lang es\nfunción f(tunggu): devolver tunggu + 1");
    }

    #[test]
    fn user_names_stay() {
        // `panjang` is a variable in this function, and a library name in the other one.
        let src = "fungsi f(panjang) { kembalikan panjang }\nfungsi g(x) { kembalikan panjang(x) }";
        assert_eq!(to(src, "en"), "def f(panjang) { return panjang }\ndef g(x) { return len(x) }");
        // `longitud` is taken in this scope, so the canonical name is used.
        let src = "def f(longitud): return len(longitud)";
        assert_eq!(to(src, "es"), "#lang es\nfunción f(longitud): devolver len(longitud)");
        assert_eq!(to("e.type.match(type=1)", "id"), "e.type.match(type=1)");
        // `stop` alone on a line says nothing about a variable: there it is the keyword.
        let src = "def f(stop):\n  if stop > 0:\n    for x in y:\n      break";
        assert_eq!(to(&to(src, "nl"), "en"), src);
    }

    #[test]
    fn first_line() {
        assert_eq!(to("#!/usr/bin/env wear\nif a: b", "es"), "#!/usr/bin/env wear\n#lang es\nsi a: b");
        assert_eq!(to("#!/usr/bin/env wear\n#lang es\nsi a: b", "en"), "#!/usr/bin/env wear\nif a: b");
        assert_eq!(translate("si a: b", Some("es"), "en").expect("a program"), "if a: b");
        assert_eq!(to("f\"{a if a is not none else 'none'}\"", "id"), "f\"{a jika a bukan kosong lainnya 'none'}\"");
        assert_eq!(to("f\"{a jika a bukan kosong lainnya 'none'}\"", "en"), "f\"{a if a is not none else 'none'}\"");
        assert_eq!(to("if func is none: a", "id"), "jika func adalah kosong: a");
        // "is not" is one word in Indonesian.
        let id = "jika a bukan kosong dan bukan b: c";
        let en = "if a is not none and not b: c";
        assert_eq!(translate(id, None, "en").expect("a program"), en);
        assert_eq!(translate(en, None, "id").expect("a program"), id);
        assert_eq!(translate("a adalah  bukan b", None, "id").expect("a program"), "a bukan b");
        // `jika` is a name here, which only works while Indonesian is off.
        assert_eq!(to("#lang es\njika = 1", "en"), "#lang en\njika = 1");
    }

    #[test]
    fn problems() {
        assert_eq!(fails("x", "xx"), "there is no dialect `xx`");
        assert_eq!(fails("if a", "es"), "expected `:` or `{` after the `if` line");
        assert_eq!(fails("mientras = 1", "es"), "`mientras` is a keyword in the dialect `es`");
        assert_eq!(fails("def stop(): pass\nfor x in y:\n  if x: break", "nl"), "`stop` is a keyword in the dialect `nl`");
    }
}
