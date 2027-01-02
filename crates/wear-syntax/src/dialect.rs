//! Keyword tables, one text file per human language in `locales/`.
//!
//! English is always active; Indonesian too, unless the file selects another dialect.

use crate::diag::Lang;
use crate::lexer::{self, Lexed};
use crate::map::HashMap;
use crate::name::Name;
use crate::token::Kw;
use std::sync::OnceLock;

/// One word of a table. Soft words are identifiers wherever the keyword reading does not fit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Word {
    pub text: String,
    pub soft: bool,
}

#[derive(Clone, Debug)]
pub struct Dialect {
    /// Short code used in `#lang es` and `--lang es`.
    pub code: String,
    /// English name of the language.
    pub name: String,
    /// Name of the language in that language.
    pub native: String,
    /// Keywords; the first word of each entry is the preferred one.
    pub keywords: Vec<(Kw, Vec<Word>)>,
    /// Canonical library name and its localized aliases, preferred one first.
    pub library: Vec<(String, Vec<String>)>,
}

impl Dialect {
    /// Preferred word for a keyword, if this language has its own.
    pub fn keyword(&self, kw: Kw) -> Option<&str> {
        self.keywords.iter().find(|(k, _)| *k == kw).map(|(_, w)| w[0].text.as_str())
    }

    /// Preferred localized name of a library function or type.
    pub fn library_name(&self, canonical: &str) -> Option<&str> {
        self.library.iter().find(|(c, _)| c == canonical).map(|(_, w)| w[0].as_str())
    }

    /// Canonical name of a localized library function or type.
    pub fn library_canonical(&self, word: &str) -> Option<&str> {
        self.library.iter().find(|(_, ws)| ws.iter().any(|w| w == word)).map(|(c, _)| c.as_str())
    }

    /// The ways to write a part of a program in this language: an English keyword or name of the library with the signs
    /// around it, like `type(`. None if it has no words of its own for it.
    pub fn spellings(&self, part: &str) -> Vec<String> {
        let sign = |c: char| !lexer::is_ident_part(c);
        let word = part.trim_matches(sign);
        let Some(at) = part.find(word).filter(|_| !word.is_empty()) else { return vec![] };
        let keyword = self.keywords.iter().filter(|(k, _)| k.canonical() == word).flat_map(|(_, ws)| ws.iter().map(|w| &w.text));
        let name = self.library.iter().filter(|(c, _)| c == word).flat_map(|(_, ws)| ws);
        keyword.chain(name).map(|w| format!("{}{w}{}", &part[..at], &part[at + word.len()..])).collect()
    }

    fn parse(text: &str) -> Result<Dialect, String> {
        let mut d = Dialect {
            code: String::new(),
            name: String::new(),
            native: String::new(),
            keywords: vec![],
            library: vec![],
        };
        let mut section = "";
        for (n, line) in text.lines().enumerate() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            if let Some(s) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
                section = s;
                continue;
            }
            let (key, value) = line
                .split_once('=')
                .map(|(k, v)| (k.trim(), v.trim()))
                .ok_or_else(|| format!("line {}: expected `key = value`", n + 1))?;
            let words = || value.split_whitespace().map(str::to_string);
            match section {
                "" => match key {
                    "code" => d.code = value.to_string(),
                    "name" => d.name = value.to_string(),
                    "native" => d.native = value.to_string(),
                    _ => return Err(format!("line {}: unknown key `{key}`", n + 1)),
                },
                "keywords" => {
                    let kw = *Kw::ALL
                        .iter()
                        .find(|k| k.canonical() == key)
                        .ok_or_else(|| format!("line {}: unknown keyword `{key}`", n + 1))?;
                    let words: Vec<Word> = words()
                        .map(|w| match w.strip_suffix('?') {
                            Some(w) => Word { text: w.to_string(), soft: true },
                            None => Word { text: w, soft: kw.always_soft() },
                        })
                        .collect();
                    if words.is_empty() {
                        return Err(format!("line {}: no word for `{key}`", n + 1));
                    }
                    d.keywords.push((kw, words));
                }
                "library" => {
                    let words: Vec<String> = words().collect();
                    if words.is_empty() {
                        return Err(format!("line {}: no word for `{key}`", n + 1));
                    }
                    d.library.push((key.to_string(), words));
                }
                _ => return Err(format!("line {}: unknown section `{section}`", n + 1)),
            }
        }
        if d.code.is_empty() || d.name.is_empty() || d.native.is_empty() {
            return Err("code, name and native are required".into());
        }
        Ok(d)
    }
}

const TABLES: &[&str] = &[
    include_str!("../locales/en.txt"),
    include_str!("../locales/id.txt"),
    include_str!("../locales/es.txt"),
    include_str!("../locales/pt.txt"),
    include_str!("../locales/fr.txt"),
    include_str!("../locales/de.txt"),
    include_str!("../locales/ja.txt"),
    include_str!("../locales/jv.txt"),
    include_str!("../locales/ms.txt"),
    include_str!("../locales/nl.txt"),
];

/// All dialects that ship with the compiler, English first.
pub fn all() -> &'static [Dialect] {
    static ALL: OnceLock<Vec<Dialect>> = OnceLock::new();
    ALL.get_or_init(|| TABLES.iter().map(|t| table(t)).collect())
}

fn table(text: &str) -> Dialect {
    // The tables are part of the compiler; a unit test loads every one of them.
    Dialect::parse(text).unwrap_or_else(|e| panic!("broken dialect table: {e}"))
}

/// English and Indonesian: most programs need no other table.
fn usual() -> &'static [Dialect; 2] {
    static USUAL: OnceLock<[Dialect; 2]> = OnceLock::new();
    USUAL.get_or_init(|| [table(TABLES[0]), table(TABLES[1])])
}

/// Finds a dialect by its code (`es`, `es-MX`) or by its name in English or in its own language.
pub fn find(name: &str) -> Option<&'static Dialect> {
    if let Some(d) = usual().iter().find(|d| d.code == name) {
        return Some(d);
    }
    let name = name.trim().to_lowercase();
    let short = name.split(['-', '_']).next().unwrap_or("");
    all()
        .iter()
        .find(|d| d.code == name || d.name.to_lowercase() == name || d.native.to_lowercase() == name)
        .or_else(|| all().iter().find(|d| d.code == short && name.len() > short.len()))
}

/// Codes of all dialects, for messages: `en, id, es`.
pub fn codes() -> String {
    all().iter().map(|d| d.code.as_str()).collect::<Vec<_>>().join(", ")
}

/// Guesses the language for diagnostics: Indonesian when the file mostly uses Indonesian (or Malay
/// or Javanese) keywords.
pub fn detect(text: &str) -> Lang {
    said(text).unwrap_or_else(|| of_words(&lexer::lex(text, Default::default(), &Words::new(None))))
}

/// The same for a file that says in which dialect it is written.
pub(crate) fn said(text: &str) -> Option<Lang> {
    let d = lexer::directive(text).and_then(|(_, _, name)| find(name))?;
    Some(if matches!(d.code.as_str(), "id" | "ms" | "jv") { Lang::Id } else { Lang::En })
}

/// The same for a file that does not, read with the words of English and Indonesian.
pub(crate) fn of_words(file: &Lexed) -> Lang {
    /// 1 for the words that only Indonesian has, -1 for those that only English has.
    static SIDES: OnceLock<HashMap<&'static str, i64>> = OnceLock::new();
    let sides = SIDES.get_or_init(|| {
        let [en, id] = usual().each_ref().map(|d| {
            let keywords = d.keywords.iter().flat_map(|(_, ws)| ws.iter().map(|w| w.text.as_str()));
            keywords.chain(d.library.iter().flat_map(|(_, ws)| ws.iter().map(String::as_str)))
        });
        let mut sides: HashMap<_, _> = id.map(|w| (w, 1)).collect();
        for w in en.chain(["print"]) {
            sides.entry(w).and_modify(|s| *s = 0.min(*s)).or_insert(-1);
        }
        sides
    });
    let score: i64 = file.words.iter().map(|(w, times)| sides.get(&**w).map_or(0, |s| s * *times as i64)).sum();
    if score > 0 { Lang::Id } else { Lang::En }
}

/// The words that are active in one file.
#[derive(Clone, Debug)]
pub struct Words {
    /// English and Indonesian.
    pub(crate) usual: bool,
    keywords: HashMap<&'static str, (Kw, bool)>,
    /// Localized library names that the parser replaces by the canonical ones. Indonesian names are
    /// declared by the standard library itself, except for `cetak`, which has its own syntax.
    library: HashMap<&'static str, Name>,
    /// Bit `n`: one of them is `n` bytes long. Without a dialect it is a single one, and every name asks.
    lengths: u64,
}

impl Words {
    /// English and Indonesian, or English and the given dialect.
    pub fn new(extra: Option<&'static Dialect>) -> Words {
        let [english, indonesian] = usual();
        let mut w = Words { usual: extra.is_none(), keywords: HashMap::default(), library: HashMap::default(), lengths: 0 };
        w.add(english);
        match extra {
            None => {
                w.add(indonesian);
                w.library.insert("cetak", "print".into());
            }
            Some(d) => {
                w.add(d);
                for (canonical, words) in &d.library {
                    for word in words {
                        if d.code != "id" || word == "cetak" {
                            w.library.insert(word, canonical.as_str().into());
                        }
                    }
                }
            }
        }
        w.lengths = w.library.keys().fold(0, |all, k| all | 1 << k.len().min(63));
        w
    }

    fn add(&mut self, d: &'static Dialect) {
        for (kw, words) in &d.keywords {
            for word in words {
                self.keywords.entry(&word.text).or_insert((*kw, word.soft));
            }
        }
    }

    pub fn keyword(&self, word: &str) -> Option<(Kw, bool)> {
        self.keywords.get(word).copied()
    }

    pub fn library(&self, word: &str) -> Option<&Name> {
        if self.lengths >> word.len().min(63) & 1 == 0 { None } else { self.library.get(word) }
    }

    pub fn is_print(&self, word: &str) -> bool {
        word == "print" || self.library(word).is_some_and(|c| &**c == "print")
    }

    pub fn iter(&self) -> impl Iterator<Item = (&'static str, Kw)> + '_ {
        self.keywords.iter().map(|(w, (k, _))| (*w, *k))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tables_are_unambiguous() {
        assert_eq!(codes(), "en, id, es, pt, fr, de, ja, jv, ms, nl");
        let english: HashMap<&str, Kw> =
            all()[0].keywords.iter().flat_map(|(k, ws)| ws.iter().map(move |w| (w.text.as_str(), *k))).collect();
        for d in all() {
            let mut seen: HashMap<&str, String> = HashMap::default();
            for (kw, words) in &d.keywords {
                for w in words {
                    let old = seen.insert(&w.text, kw.canonical().to_string());
                    assert_eq!(old, None, "{}: `{}` stands for two keywords", d.code, w.text);
                    if let Some(other) = english.get(w.text.as_str()) {
                        assert_eq!(other, kw, "{}: `{}` is another keyword in English", d.code, w.text);
                    }
                    let mut chars = w.text.chars();
                    assert!(chars.next().is_some_and(crate::lexer::is_ident_start) && chars.all(crate::lexer::is_ident_part));
                }
            }
            for (canonical, words) in &d.library {
                for w in words {
                    let old = seen.insert(w, canonical.clone());
                    assert_eq!(old, None, "{}: `{w}` has two meanings", d.code);
                    assert!(!english.contains_key(w.as_str()), "{}: `{w}` is an English keyword", d.code);
                }
            }
        }
    }

    #[test]
    fn spellings() {
        let es = find("es").unwrap();
        assert_eq!(es.spellings("type("), ["tipo("]);
        assert_eq!(es.spellings("(dict"), ["(diccionario"]);
        assert_eq!(es.spellings("yield"), es.spellings(" yield ").iter().map(|w| w.trim()).collect::<Vec<_>>());
        assert!(!es.spellings("yield").is_empty() && es.spellings("__dict__").is_empty() && es.spellings("|>").is_empty());
    }

    #[test]
    fn every_dialect_has_the_common_words() {
        use Kw::*;
        for d in &all()[1..] {
            for kw in [Def, Return, If, Elif, Else, While, For, Break, Continue, And, Or, Not, True, False, None, Class, Import, From, Try, Except, Raise, Match, Case] {
                assert!(d.keyword(kw).is_some(), "{}: no word for `{}`", d.code, kw.canonical());
            }
            for name in ["print", "len", "input", "str", "int", "float", "bool", "list", "dict", "range"] {
                assert!(d.library_name(name).is_some(), "{}: no word for `{name}`", d.code);
            }
        }
    }

    #[test]
    fn finding() {
        for name in ["es", "ES", "es-MX", "Spanish", "español", " es "] {
            assert_eq!(find(name).map(|d| d.code.as_str()), Some("es"), "{name}");
        }
        for name in ["", "xx", "e", "-"] {
            assert!(find(name).is_none(), "{name}");
        }
        assert_eq!(find("de").and_then(|d| d.library_canonical("länge")), Some("len"));
    }

    #[test]
    fn broken_tables_are_reported() {
        for (text, want) in [
            ("x", "expected `key = value`"),
            ("[keywords]\nfoo = a", "unknown keyword"),
            ("[keywords]\nif =", "no word"),
            ("[abc]\nif = a", "unknown section"),
            ("code = a", "required"),
        ] {
            let e = Dialect::parse(text).expect_err(text);
            assert!(e.contains(want), "{e}");
        }
    }

    #[test]
    fn language_of_a_file() {
        assert_eq!(detect("jika x: cetak x"), Lang::Id);
        assert_eq!(detect("if x: print x"), Lang::En);
        assert_eq!(detect(""), Lang::En);
        assert_eq!(detect("# jika\nprint('jika untuk selama')"), Lang::En);
        assert_eq!(detect("#lang ms\nif x: print x"), Lang::Id);
        assert_eq!(detect("#lang de\nwenn x: ausgeben x"), Lang::En);
        assert_eq!(detect("fungsi f( {{ \"jika"), Lang::Id);
    }
}
