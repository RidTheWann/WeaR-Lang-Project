//! The part of TOML that `wear.toml` and `wear.lock` use: tables, lists of tables, texts, whole numbers, `true` and
//! `false`, lists and `{ inline = "tables" }`. The lines of everything are kept, so that a file can be changed without
//! touching the rest of it.

use crate::ui::tr;

#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Text(String),
    Number(i64),
    Bool(bool),
    List(Vec<Value>),
    Table(Vec<Entry>),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub key: String,
    pub value: Value,
    /// First and last line, counted from 1.
    pub lines: (usize, usize),
}

/// `[a.b]` or `[[a.b]]` and what follows up to the next one. The first section has no header.
#[derive(Clone, Debug, PartialEq)]
pub struct Section {
    pub path: Vec<String>,
    pub is_list: bool,
    pub line: usize,
    pub entries: Vec<Entry>,
}

#[derive(Debug, PartialEq)]
pub struct Problem {
    pub line: usize,
    pub text: String,
}

type Read<T> = Result<T, Problem>;

/// Values inside values; the files come from strangers and must not exhaust the stack.
const MAX_DEPTH: usize = 32;

pub fn get<'a>(entries: &'a [Entry], key: &str) -> Option<&'a Entry> {
    entries.iter().find(|e| e.key == key)
}

pub fn parse(text: &str) -> Read<Vec<Section>> {
    let mut p = Parser { text: text.strip_prefix('\u{feff}').unwrap_or(text), pos: 0, line: 1 };
    let mut sections = vec![Section { path: vec![], is_list: false, line: 0, entries: vec![] }];
    loop {
        p.blank_lines();
        let Some(c) = p.peek() else { return Ok(sections) };
        let line = p.line;
        if c == '[' {
            let is_list = p.rest().starts_with("[[");
            p.pos += 1 + is_list as usize;
            let path = p.path()?;
            p.expect(if is_list { "]]" } else { "]" })?;
            let clash = |s: &Section| s.path == path && !(is_list && s.is_list);
            if sections.iter().skip(1).any(clash) {
                let name = path.join(".");
                return Err(p.fail(line, tr!("[{name}] is there twice", "[{name}] ada dua kali")));
            }
            sections.push(Section { path, is_list, line, entries: vec![] });
        } else {
            let entry = p.entry(0)?;
            // There is always the first one.
            if let Some(section) = sections.last_mut() {
                p.add(&mut section.entries, entry)?;
            }
        }
        p.end_of_line()?;
    }
}

struct Parser<'a> {
    text: &'a str,
    pos: usize,
    line: usize,
}

fn is_bare(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '-' || c == '_'
}

impl Parser<'_> {
    fn rest(&self) -> &str {
        &self.text[self.pos..]
    }

    fn peek(&self) -> Option<char> {
        self.rest().chars().next()
    }

    fn bump(&mut self) -> Option<char> {
        let c = self.peek()?;
        self.pos += c.len_utf8();
        self.line += (c == '\n') as usize;
        Some(c)
    }

    fn fail(&self, line: usize, text: String) -> Problem {
        Problem { line, text }
    }

    fn unexpected(&self, wanted_en: &str, wanted_id: &str) -> Problem {
        let found = match self.peek() {
            None => tr!("the end of the file", "akhir berkas"),
            Some('\n' | '\r') => tr!("the end of the line", "akhir baris"),
            Some(c) => format!("`{}`", c.escape_debug()),
        };
        self.fail(self.line, tr!("expected {wanted_en}, found {found}", "seharusnya {wanted_id}, bukan {found}"))
    }

    fn spaces(&mut self) {
        while matches!(self.peek(), Some(' ' | '\t')) {
            self.pos += 1;
        }
    }

    fn comment(&mut self) {
        if self.peek() == Some('#') {
            self.pos += self.rest().find('\n').unwrap_or(self.rest().len());
        }
    }

    /// Empty lines, comments, and the space in front of what follows.
    fn blank_lines(&mut self) {
        loop {
            self.spaces();
            self.comment();
            if !matches!(self.peek(), Some('\n' | '\r')) {
                return;
            }
            self.bump();
        }
    }

    fn end_of_line(&mut self) -> Read<()> {
        self.spaces();
        self.comment();
        match self.rest() {
            "" => Ok(()),
            r if r.starts_with('\n') || r.starts_with("\r\n") => Ok(()),
            _ => Err(self.unexpected("the end of the line", "akhir baris")),
        }
    }

    fn expect(&mut self, what: &str) -> Read<()> {
        self.spaces();
        if !self.rest().starts_with(what) {
            return Err(self.unexpected(&format!("`{what}`"), &format!("`{what}`")));
        }
        self.pos += what.len();
        Ok(())
    }

    fn key(&mut self) -> Read<String> {
        self.spaces();
        if let Some('"' | '\'') = self.peek() {
            return self.string();
        }
        let end = self.rest().find(|c| !is_bare(c)).unwrap_or(self.rest().len());
        if end == 0 {
            return Err(self.unexpected("a name", "sebuah nama"));
        }
        let key = self.rest()[..end].to_string();
        self.pos += end;
        Ok(key)
    }

    /// `a.b` in a header.
    fn path(&mut self) -> Read<Vec<String>> {
        let mut path = vec![self.key()?];
        loop {
            self.spaces();
            if self.peek() != Some('.') {
                return Ok(path);
            }
            self.pos += 1;
            path.push(self.key()?);
        }
    }

    fn entry(&mut self, depth: usize) -> Read<Entry> {
        let line = self.line;
        let key = self.key()?;
        self.spaces();
        if self.peek() == Some('.') {
            return Err(self.fail(
                line,
                tr!("names with dots are not supported here; write `{key} = {{ ... }}`", "nama dengan titik tidak didukung di sini; tulis `{key} = {{ ... }}`"),
            ));
        }
        self.expect("=")?;
        self.spaces();
        let value = self.value(depth)?;
        Ok(Entry { key, value, lines: (line, self.line) })
    }

    fn add(&self, entries: &mut Vec<Entry>, entry: Entry) -> Read<()> {
        if get(entries, &entry.key).is_some() {
            let key = &entry.key;
            return Err(self.fail(entry.lines.0, tr!("`{key}` is there twice", "`{key}` ada dua kali")));
        }
        entries.push(entry);
        Ok(())
    }

    fn value(&mut self, depth: usize) -> Read<Value> {
        if depth > MAX_DEPTH {
            return Err(self.fail(self.line, tr!("too many brackets inside each other", "terlalu banyak kurung bersarang")));
        }
        match self.peek() {
            Some('"' | '\'') => Ok(Value::Text(self.string()?)),
            Some('[') => {
                self.pos += 1;
                let mut items = vec![];
                loop {
                    self.blank_lines();
                    if self.peek() == Some(']') {
                        break;
                    }
                    items.push(self.value(depth + 1)?);
                    self.blank_lines();
                    match self.peek() {
                        Some(',') => self.pos += 1,
                        Some(']') => break,
                        _ => return Err(self.unexpected("`,` or `]`", "`,` atau `]`")),
                    }
                }
                self.pos += 1;
                Ok(Value::List(items))
            }
            Some('{') => {
                self.pos += 1;
                let mut entries = vec![];
                self.spaces();
                while self.peek() != Some('}') {
                    let entry = self.entry(depth + 1)?;
                    self.add(&mut entries, entry)?;
                    self.spaces();
                    match self.peek() {
                        Some(',') => self.pos += 1,
                        Some('}') => break,
                        _ => return Err(self.unexpected("`,` or `}`", "`,` atau `}`")),
                    }
                    self.spaces();
                }
                self.pos += 1;
                Ok(Value::Table(entries))
            }
            _ => {
                let end = self.rest().find(|c: char| !is_bare(c) && !matches!(c, '+' | '.' | ':')).unwrap_or(self.rest().len());
                let word = &self.rest()[..end];
                let value = match word {
                    "true" => Some(Value::Bool(true)),
                    "false" => Some(Value::Bool(false)),
                    _ => word.replace('_', "").parse().ok().map(Value::Number),
                };
                let Some(value) = value else {
                    if word.is_empty() {
                        return Err(self.unexpected("a value", "sebuah nilai"));
                    }
                    return Err(self.fail(
                        self.line,
                        tr!("`{word}` is not a value that is used here; a text needs quotes", "`{word}` bukan nilai yang dipakai di sini; teks perlu tanda kutip"),
                    ));
                };
                self.pos += end;
                Ok(value)
            }
        }
    }

    fn string(&mut self) -> Read<String> {
        let line = self.line;
        let quote = self.bump().unwrap_or('"');
        if self.rest().starts_with([quote].repeat(2).iter().collect::<String>().as_str()) {
            return Err(self.fail(line, tr!("texts over several lines are not supported", "teks beberapa baris tidak didukung")));
        }
        let mut out = String::new();
        loop {
            match self.peek() {
                None | Some('\n' | '\r') => {
                    return Err(self.fail(line, tr!("the closing quote of a text is missing", "tanda kutip penutup teks tidak ada")));
                }
                Some(c) if c == quote => {
                    self.pos += 1;
                    return Ok(out);
                }
                Some('\\') if quote == '"' => {
                    self.pos += 1;
                    out.push(self.escape()?);
                }
                Some(c) => {
                    self.pos += c.len_utf8();
                    out.push(c);
                }
            }
        }
    }

    fn escape(&mut self) -> Read<char> {
        let Some(c) = self.peek().filter(|c| !matches!(c, '\n' | '\r')) else {
            return Err(self.unexpected("a letter after `\\`", "sebuah huruf setelah `\\`"));
        };
        self.pos += c.len_utf8();
        let digits = match c {
            '"' | '\\' => return Ok(c),
            'n' => return Ok('\n'),
            't' => return Ok('\t'),
            'r' => return Ok('\r'),
            'b' => return Ok('\u{8}'),
            'f' => return Ok('\u{c}'),
            'u' => 4,
            'U' => 8,
            _ => 0,
        };
        let code = self.rest().get(..digits).filter(|d| digits > 0 && d.bytes().all(|b| b.is_ascii_hexdigit()));
        let Some(found) = code.and_then(|d| u32::from_str_radix(d, 16).ok()).and_then(char::from_u32) else {
            return Err(self.fail(
                self.line,
                tr!("`\\{c}` means nothing in a text; a backslash is `\\\\`", "`\\{c}` tidak ada artinya di dalam teks; garis miring terbalik ditulis `\\\\`"),
            ));
        };
        self.pos += digits;
        Ok(found)
    }
}

/// The text as a TOML string.
pub fn quote(text: &str) -> String {
    let mut out = String::from("\"");
    for c in text.chars() {
        match c {
            '"' | '\\' => out.extend(['\\', c]),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            '\r' => out.push_str("\\r"),
            c if c.is_control() => out.push_str(&format!("\\u{:04X}", c as u32)),
            c => out.push(c),
        }
    }
    out + "\""
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(entries: &[Entry], key: &str) -> String {
        match get(entries, key).map(|e| &e.value) {
            Some(Value::Text(t)) => t.clone(),
            other => panic!("{key}: {other:?}"),
        }
    }

    #[test]
    fn a_whole_file() {
        let doc = parse(
            "\u{feff}# a comment\ntop = 1_000\r\n[package] # another\nname = \"a\"\nfull-name = 'C:\\no\\escape'\n\"quoted key\" = \"\\u00e9\\\"\\n\\\\\"\n\n\
             [dependencies]\nx = { git = \"https://e.org/x\", tag = \"v1\" } # why\nys = [\n  \"a\", # first\n  \"b\",\n]\n[dependencies.z]\non = true\n\
             [[package]]\nname = \"b\"\n[[package]]\nname = \"c\"",
        );
        // `[package]` and `[[package]]` do not go together.
        assert_eq!(doc.unwrap_err().line, 16);
        let doc = parse(
            "\u{feff}# a comment\ntop = 1_000\r\n[about] # another\nname = \"a\"\nfull-name = 'C:\\no\\escape'\n\"quoted key\" = \"\\u00e9\\\"\\n\\\\\"\n\n\
             [dependencies]\nx = { git = \"https://e.org/x\", tag = \"v1\" } # why\nys = [\n  \"a\", # first\n  \"b\",\n]\n[dependencies.z]\non = true\n\
             [[package]]\nname = \"b\"\n[[package]]\nname = \"c\"",
        )
        .unwrap();
        assert_eq!(doc.iter().map(|s| (s.path.join("."), s.is_list, s.line)).collect::<Vec<_>>(), [
            (String::new(), false, 0),
            ("about".into(), false, 3),
            ("dependencies".into(), false, 8),
            ("dependencies.z".into(), false, 14),
            ("package".into(), true, 16),
            ("package".into(), true, 18),
        ]);
        assert_eq!(doc[0].entries[0].value, Value::Number(1000));
        assert_eq!((text(&doc[1].entries, "full-name").as_str(), text(&doc[1].entries, "quoted key").as_str()), ("C:\\no\\escape", "é\"\n\\"));
        let Value::Table(x) = &doc[2].entries[0].value else { panic!() };
        assert_eq!((text(x, "git").as_str(), text(x, "tag").as_str()), ("https://e.org/x", "v1"));
        assert_eq!(doc[2].entries[1].lines, (10, 13));
        assert_eq!(doc[2].entries[1].value, Value::List(vec![Value::Text("a".into()), Value::Text("b".into())]));
        assert_eq!(doc[3].entries[0].value, Value::Bool(true));
        assert_eq!(parse("").unwrap().len(), 1);
        assert_eq!(parse("a = {}\nb = []").unwrap()[0].entries.len(), 2);
    }

    #[test]
    fn mistakes_have_a_line() {
        for (source, line, needle) in [
            ("a = 1\nb", 2, "expected `=`"),
            ("a = ", 1, "expected a value"),
            ("a = hello", 1, "needs quotes"),
            ("a = 1.5", 1, "needs quotes"),
            ("\na = \"x", 2, "closing quote"),
            ("a = \"x\ny\"", 1, "closing quote"),
            ("a = \"\"\"x\"\"\"", 1, "several lines"),
            ("a = \"\\x\"", 1, "backslash"),
            ("a = \"\\uD800\"", 1, "backslash"),
            ("a = \"\\u12\"", 1, "backslash"),
            ("a = 1 b = 2", 1, "end of the line"),
            ("a = 1\na = 2", 2, "twice"),
            ("a = { x = 1, x = 2 }", 1, "twice"),
            ("[a]\n[b]\n[a]", 3, "twice"),
            ("[a", 1, "expected `]`"),
            ("[]", 1, "expected a name"),
            ("a.b = 1", 1, "dots"),
            ("a = [1", 1, "`,` or `]`"),
            ("a = { b = 1,\n c = 2 }", 1, "expected a name"),
            ("= 1", 1, "expected a name"),
            ("a = \"é\u{1F600}", 1, "closing quote"),
        ] {
            let problem = parse(source).expect_err(source);
            assert_eq!(problem.line, line, "{source:?}: {}", problem.text);
            assert!(problem.text.contains(needle), "{source:?}: {}", problem.text);
        }
        assert!(parse(&format!("a = {}", "[".repeat(100_000))).unwrap_err().text.contains("brackets"));
    }

    #[test]
    fn quoted_texts_come_back() {
        for t in ["", "a b", "\"\\\n\t\r", "C:\\x", "é\u{1}\u{7f}\u{85}"] {
            assert_eq!(text(&parse(&format!("a = {}", quote(t))).unwrap()[0].entries, "a"), t);
        }
    }
}
