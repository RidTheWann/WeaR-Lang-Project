//! Turns source text into tokens. Never fails: problems are reported and lexing goes on.

use crate::diag::Diag;
use crate::dialect::Words;
use crate::map::{of_bytes, HashMap, HashSet};
use crate::name::{Name, Names};
use crate::source::{FileId, Span};
use crate::token::{Comment, FTok, Kw, Op, Spec, Tok, Token};
use std::rc::Rc;

#[derive(Clone, Debug)]
pub struct Lexed {
    /// Ends with exactly one `Eof`.
    pub tokens: Vec<Token>,
    pub comments: Vec<Comment>,
    pub diags: Vec<Diag>,
    /// Every word of the program and how often it occurs, those in f-strings not counted.
    pub(crate) words: Vec<(Name, u32)>,
}

/// Lexes a whole file.
pub fn lex(src: &str, file: FileId, words: &Words) -> Lexed {
    let mut lx = Lexer::new(src, file, words, 0, src.len());
    // Programs have a token for every four to five bytes, dense ones for less than four. What is not used costs nothing.
    lx.tokens.reserve(src.len() / 3 + 1);
    lx.run();
    lx.lost_divisions();
    lx.lonely_names();
    lx.done()
}

/// Lexes `src[lo..hi]`; all positions refer to `src`.
pub fn lex_range(src: &str, file: FileId, words: &Words, lo: usize, hi: usize) -> Lexed {
    let mut lx = Lexer::new(src, file, words, lo, hi.min(src.len()));
    lx.run();
    lx.done()
}

/// The `#lang es` / `# bahasa: es` line: byte range of the name and the name itself. It must be the
/// first line, or the second one after `#!`.
pub fn directive(src: &str) -> Option<(usize, usize, &str)> {
    let mut at = 0;
    for (n, line) in src.split_inclusive('\n').take(2).enumerate() {
        if n == 0 && line.starts_with("#!") {
            at += line.len();
            continue;
        }
        let text = line.trim_end();
        let body = text.trim_start().strip_prefix('#').or_else(|| text.trim_start().strip_prefix("//"))?;
        let name = match body.strip_prefix("lang") {
            Some(rest) if rest.starts_with([' ', '\t']) => rest,
            _ => {
                let (key, rest) = body.split_once(':')?;
                if !["lang", "language", "bahasa"].contains(&key.trim().to_lowercase().as_str()) {
                    return None;
                }
                rest
            }
        };
        let name = name.trim_start_matches([':', ' ', '\t']);
        let hi = at + text.len();
        let lo = hi - name.len();
        // Prose such as `# language: this file ...` is not a directive.
        if name.is_empty() || name.split_whitespace().count() > 2 {
            return None;
        }
        return Some((lo, hi, name));
    }
    None
}

/// `2`, `len(b) + 1)`, `b.size:` - operands and operators in turn, made of known names.
fn rest_of_expression(text: &str, names: &HashSet<&str>) -> bool {
    let mut rest = text.trim().trim_end_matches([';', ':', ',', '{']).trim_end();
    let mut open = vec![];
    let mut operand = false;
    while let Some(c) = rest.chars().next() {
        let word = |s: &str| s.find(|c| !is_ident_part(c)).unwrap_or(s.len());
        let mut size = c.len_utf8();
        match c {
            ' ' => {}
            _ if is_ident_part(c) && !operand => {
                size = word(rest);
                if c.is_ascii_digit() {
                    let fraction = rest[size..].strip_prefix('.').map_or(0, |f| word(f) + 1);
                    size += fraction;
                } else if !names.contains(&rest[..size]) {
                    return false;
                }
                operand = true;
            }
            '.' if operand => {
                let n = word(&rest[1..]);
                if n == 0 {
                    return false;
                }
                size += n;
            }
            '(' | '[' => {
                open.push(operand);
                operand = false;
            }
            // `f()`, and brackets that were opened before the `//`.
            ')' | ']' if operand || open.last() == Some(&true) => {
                open.pop();
                operand = true;
            }
            '+' | '-' | '*' | '/' | '%' | '<' | '>' | ',' if operand => operand = false,
            '=' if rest.starts_with("==") && operand => {
                size = 2;
                operand = false;
            }
            _ => return false,
        }
        rest = &rest[size..];
    }
    operand && open.is_empty()
}

pub(crate) fn is_ident_start(c: char) -> bool {
    c == '_' || c.is_alphabetic()
}

pub(crate) fn is_ident_part(c: char) -> bool {
    // Combining marks follow their base letter in decomposed text.
    c == '_' || c.is_alphanumeric() || ('\u{300}'..='\u{36f}').contains(&c)
}

/// What a byte of the source can be a part of.
mod class {
    /// `_`, ASCII letters and digits.
    pub const WORD: u8 = 1;
    pub const DIGIT: u8 = 2;
    /// May mean something inside a string: quotes, backslash, braces, line ends.
    pub const STOP: u8 = 4;
    /// One column wide.
    pub const COLUMN: u8 = 8;
    /// Starts a token wherever it stands: no white space, and no part of a comment.
    pub const CODE: u8 = 16;
}

const CLASS: [u8; 256] = {
    let mut t = [0; 256];
    let mut b = 0;
    while b < 256 {
        let c = b as u8;
        t[b] = (c.is_ascii_alphanumeric() || c == b'_') as u8 * class::WORD
            | c.is_ascii_digit() as u8 * class::DIGIT
            | matches!(c, b'"' | b'\'' | b'\\' | b'{' | b'}' | b'\n' | b'\r') as u8 * class::STOP
            | (c.is_ascii() && !matches!(c, b'\t' | b'\r')) as u8 * class::COLUMN
            | (c.is_ascii() && !matches!(c, b' ' | b'\t' | b'\r' | b'\n' | 0x0b | 0x0c | b'#' | b'/' | b'\\')) as u8 * class::CODE;
        b += 1;
    }
    t
};

fn is(b: u8, class: u8) -> bool {
    CLASS[b as usize] & class != 0
}

/// The words that occurred so far: a hash table with linear probing. Its size is a power of two.
struct Seen {
    slots: Vec<Option<Word>>,
    count: usize,
}

#[derive(Clone, Copy)]
struct Word {
    name: Name,
    /// The lower half of the hash.
    hash: u32,
    times: u32,
    kw: Option<Kw>,
    soft: bool,
}

impl Seen {
    fn new() -> Seen {
        Seen { slots: vec![None; 256], count: 0 }
    }

    /// The place of a word. It is empty if the word is new.
    #[inline]
    fn place(&self, text: &str, hash: u64) -> usize {
        let mask = self.slots.len() - 1;
        let mut at = hash as usize & mask;
        while let Some(w) = &self.slots[at] {
            if w.hash == hash as u32 && *w.name == *text {
                break;
            }
            at = (at + 1) & mask;
        }
        at
    }

    fn grow(&mut self) {
        let size = self.slots.len() * 2;
        for w in std::mem::replace(&mut self.slots, vec![None; size]).into_iter().flatten() {
            let mut at = w.hash as usize & (size - 1);
            while self.slots[at].is_some() {
                at = (at + 1) & (size - 1);
            }
            self.slots[at] = Some(w);
        }
    }
}

/// How many f-strings may be nested inside each other.
const MAX_FSTRING_DEPTH: u32 = 8;

struct Lexer<'a> {
    src: &'a str,
    /// The source up to `end`.
    bytes: &'a [u8],
    file: FileId,
    words: &'a Words,
    seen: Seen,
    pos: usize,
    end: usize,
    line: u32,
    /// All characters are one byte long and one column wide.
    plain: bool,
    /// Byte offset and column up to which columns were computed on the current line.
    col_pos: usize,
    col: u32,
    /// Column of the first token of the current logical line.
    indent: u32,
    tokens: Vec<Token>,
    comments: Vec<Comment>,
    /// What `//` means in this file, decided by the first one.
    slashes: Slashes,
    /// Open `(` and `[`.
    depth: usize,
    /// `//` after an operand, see `lost_divisions`.
    divisions: Vec<(usize, usize)>,
    /// `// name` at the end of a line, read as a division.
    lonely: Vec<(usize, Name)>,
    diags: Vec<Diag>,
    /// Set while reading `{...}` of an f-string.
    in_fstring: u32,
}

/// `//` is floor division as in Python. In files that write their comments with `//`, as WeaR 1 did, it
/// always starts a comment.
#[derive(Clone, Copy, PartialEq)]
enum Slashes {
    Unknown,
    Comment,
    Divide,
}

#[derive(Default)]
struct Trivia {
    newline: bool,
    joined: bool,
    space: bool,
}

impl<'a> Lexer<'a> {
    fn new(src: &'a str, file: FileId, words: &'a Words, lo: usize, hi: usize) -> Self {
        let line_start = src[..lo].rfind('\n').map_or(0, |i| i + 1);
        let line = src[..lo].bytes().filter(|&b| b == b'\n').count() as u32 + 1;
        let mut lx = Lexer {
            src,
            bytes: &src.as_bytes()[..hi],
            file,
            words,
            seen: Seen::new(),
            pos: lo,
            end: hi,
            line,
            // Without `all`, which stops early, so that many bytes are looked at together.
            plain: !src.as_bytes()[line_start..hi].iter().fold(false, |odd, b| odd | (*b >= 0x80) | (*b == b'\t') | (*b == b'\r')),
            col_pos: line_start,
            col: 0,
            indent: 0,
            tokens: vec![],
            comments: vec![],
            slashes: Slashes::Unknown,
            depth: 0,
            divisions: vec![],
            lonely: vec![],
            diags: vec![],
            in_fstring: 0,
        };
        lx.indent = lx.column(lo);
        lx
    }

    fn done(self) -> Lexed {
        let words = self.seen.slots.into_iter().flatten().map(|w| (w.name, w.times)).collect();
        Lexed { tokens: self.tokens, comments: self.comments, diags: self.diags, words }
    }

    /// The name and the meaning of a word that is read now.
    #[inline]
    fn word(&mut self, text: &str) -> Word {
        let hash = of_bytes(text.as_bytes());
        let at = self.seen.place(text, hash);
        let times = (self.in_fstring == 0) as u32;
        match &mut self.seen.slots[at] {
            Some(w) => {
                w.times += times;
                *w
            }
            None => self.new_word(text, hash, at, times),
        }
    }

    #[cold]
    fn new_word(&mut self, text: &str, hash: u64, at: usize, times: u32) -> Word {
        let (kw, soft) = self.words.keyword(text).map_or((None, false), |(k, s)| (Some(k), s));
        let word = Word { name: Names::lock().hashed(text, hash), hash: hash as u32, times, kw, soft };
        self.seen.slots[at] = Some(word);
        self.seen.count += 1;
        if self.seen.count * 2 > self.seen.slots.len() {
            self.seen.grow();
        }
        word
    }

    fn run(&mut self) {
        loop {
            let t = self.token(self.tokens.is_empty());
            let eof = t.is_eof();
            match t.op() {
                Some(Op::LParen | Op::LBracket) => self.depth += 1,
                Some(Op::RParen | Op::RBracket) => self.depth = self.depth.saturating_sub(1),
                _ => {}
            }
            self.tokens.push(t);
            if eof {
                break;
            }
        }
    }

    /// Whether the `//` at `pos` is the operator.
    fn divides(&mut self, code_before: bool) -> bool {
        let operand = self.tokens.last().is_some_and(|t| match &t.kind {
            Tok::Word { kw, soft, .. } => kw.is_none() || *soft,
            Tok::Op(op) => matches!(op, Op::RParen | Op::RBracket),
            Tok::Eof | Tok::Bad => false,
            _ => true,
        });
        if self.in_fstring > 0 {
            return operand;
        }
        let code = operand && (code_before || self.depth > 0) && self.slashes != Slashes::Comment && self.code_follows();
        if self.slashes == Slashes::Unknown {
            self.slashes = if code { Slashes::Divide } else { Slashes::Comment };
        }
        code
    }

    /// Whether the text behind the `//` at `pos` can go on as an expression: an operand that is not
    /// followed by another word, as it is in prose.
    fn code_follows(&mut self) -> bool {
        let lo = self.pos + 2;
        let line = self.src[lo..self.end].split('\n').next().unwrap_or("").trim_end();
        if line.starts_with('=') {
            return !line.starts_with("==");
        }
        let text = line.trim_start_matches([' ', '\t', '-', '+', '~', '(', '[']);
        let Some(c) = text.chars().next() else {
            // The operand may stand on the next line inside brackets.
            return self.depth > 0 && line.is_empty();
        };
        if !is_ident_part(c) && !matches!(c, '.' | '"' | '\'') {
            return false;
        }
        let word = |s: &str| s.find(|c| !is_ident_part(c)).unwrap_or(s.len());
        let mut rest = text;
        loop {
            rest = &rest[word(rest)..];
            match rest.strip_prefix('.') {
                Some(r) if r.starts_with(is_ident_part) => rest = r,
                _ => break,
            }
        }
        let after = rest.trim_start();
        if after.is_empty() {
            if is_ident_start(c) && !text.contains('.') {
                self.lonely.push((self.pos, text.into()));
            }
            return true;
        }
        if after.starts_with(is_ident_part) {
            // `a // b if c else d`, but not `// two words`
            return self.words.keyword(&after[..word(after)]).is_some_and(|(kw, _)| kw != Kw::Is);
        }
        if after.starts_with(':') && self.depth == 0 {
            // `if a // b:`, but not `// note: ...`
            let start = self.tokens.iter().rposition(|t| t.first).unwrap_or(0);
            let line = &self.tokens[start..];
            return after.len() == 1 || line.iter().any(|t| t.is(Op::LBrace) || matches!(t.kind, Tok::Word { kw: Some(_), soft: false, .. }));
        }
        !after.starts_with('.')
    }

    /// `x = 5 // apples` divides by `apples`. If that name stands nowhere else it was meant as a comment.
    fn lonely_names(&mut self) {
        for (at, name) in std::mem::take(&mut self.lonely) {
            let uses = self.tokens.iter().filter(|t| matches!(&t.kind, Tok::Word { text, .. } if *text == name)).count();
            if uses <= 1 {
                let d = Diag::warning(self.span(at, at + 2), "`//` divides here, as in Python", "`//` di sini berarti pembagian, seperti di Python")
                    .help("write comments with `#`", "tulis komentar dengan `#`");
                self.diags.push(d);
            }
        }
    }

    fn rest(&self) -> &'a str {
        &self.src[self.pos..self.end]
    }
    fn peek(&self) -> Option<char> {
        self.rest().chars().next()
    }
    fn span(&self, lo: usize, hi: usize) -> Span {
        Span::new(self.file, lo, hi)
    }
    fn error(&mut self, lo: usize, hi: usize, en: impl Into<String>, id: impl Into<String>) -> &mut Diag {
        self.diags.push(Diag::error(self.span(lo, hi), en, id));
        self.diags.last_mut().expect("just pushed")
    }

    /// Column of a position on the current line, at or after the last one asked for.
    #[inline]
    fn column(&mut self, pos: usize) -> u32 {
        if self.plain { self.col + (pos - self.col_pos) as u32 } else { self.wide_column(pos) }
    }

    fn wide_column(&mut self, pos: usize) -> u32 {
        let between = &self.bytes[self.col_pos..pos];
        if between.iter().all(|&b| is(b, class::COLUMN)) {
            self.col += between.len() as u32;
        } else {
            for c in self.src[self.col_pos..pos].chars() {
                self.col = match c {
                    '\t' => self.col / 4 * 4 + 4,
                    // Invisible characters must not shift a line against the others.
                    '\r' | '\u{feff}' | '\u{200b}' => self.col,
                    _ => self.col + 1,
                };
            }
        }
        self.col_pos = pos;
        self.col
    }

    fn newline(&mut self, next_line: usize) {
        self.line += 1;
        self.col_pos = next_line;
        self.col = 0;
    }

    /// Skips white space and comments.
    #[inline]
    fn trivia(&mut self) -> Trivia {
        // Most tokens stand directly behind the last one, or a space away from it.
        let next = self.pos + (self.bytes.get(self.pos) == Some(&b' ')) as usize;
        if self.bytes.get(next).is_some_and(|b| is(*b, class::CODE)) {
            let space = next > self.pos;
            self.pos = next;
            return Trivia { space, ..Trivia::default() };
        }
        self.more_trivia()
    }

    fn more_trivia(&mut self) -> Trivia {
        let mut t = Trivia::default();
        let begin = self.pos;
        // True when something other than white space stands before `pos` on its line.
        let mut code_before = !self.tokens.is_empty() || self.in_fstring > 0;
        while let Some(&b) = self.bytes.get(self.pos) {
            let start = self.pos;
            match b {
                b' ' | b'\t' | b'\r' | 0x0b | 0x0c => self.pos += 1,
                b'\n' => {
                    self.pos += 1;
                    self.newline(self.pos);
                    while self.bytes.get(self.pos) == Some(&b' ') {
                        self.pos += 1;
                    }
                    t.newline = true;
                    code_before = false;
                }
                b'#' => self.line_comment(1, code_before),
                b'/' => match self.bytes.get(start + 1) {
                    Some(b'/') => {
                        if self.divides(code_before) {
                            break;
                        }
                        self.line_comment(2, code_before)
                    }
                    Some(b'*') => {
                        if self.block_comment(!code_before) {
                            t.newline = true;
                        }
                        code_before = true;
                    }
                    _ => break,
                },
                b'\\' => {
                    let after = self.rest()[1..].trim_start_matches([' ', '\t', '\r']);
                    let next = self.end - after.len();
                    if after.starts_with('\n') {
                        self.pos = next + 1;
                        self.newline(self.pos);
                        t.joined = true;
                    } else if after.is_empty() {
                        self.pos = next;
                    } else {
                        self.pos += 1;
                        let d = self.error(
                            start,
                            start + 1,
                            "unexpected `\\`",
                            "`\\` tidak diharapkan di sini",
                        );
                        *d = d.clone().help(
                            "a backslash is only used at the very end of a line, to continue it on the next one",
                            "garis miring terbalik hanya dipakai di ujung baris untuk menyambung ke baris berikutnya",
                        );
                    }
                }
                b if b.is_ascii() => break,
                _ => match self.peek() {
                    Some(c) if c.is_whitespace() || c == '\u{feff}' || c == '\u{200b}' => self.pos += c.len_utf8(),
                    _ => break,
                },
            }
        }
        t.space = self.pos > begin;
        // `a \` newline `b` stays one line only if no real line break followed.
        t.joined &= !t.newline;
        t
    }

    fn line_comment(&mut self, marker: usize, code_before: bool) {
        let lo = self.pos;
        let line = self.rest().split('\n').next().unwrap_or("").trim_end_matches('\r');
        let text = &line[marker..];
        self.pos += line.len();
        if self.in_fstring > 0 {
            return; // reported by the caller: the closing brace is missing
        }
        let col = self.column(lo);
        self.comments.push(Comment {
            lo: lo as u32,
            hi: self.pos as u32,
            line: self.line,
            end_line: self.line,
            col,
            own_line: !code_before,
        });
        let operand = |c: char| is_ident_part(c) || matches!(c, ')' | ']' | '"' | '\'' | '!');
        if marker != 2 || !code_before || !self.src[..lo].trim_end().ends_with(operand) {
            return;
        }
        // `a // b` and `a//b`, but not `a  // b` or `a //b`.
        let before = &self.src[..lo];
        let gap = before.len() - before.trim_end_matches(' ').len();
        let after = text.strip_prefix('=').unwrap_or(text);
        if gap <= 1 && after.starts_with(' ') == (gap == 1) {
            self.divisions.push((lo, self.pos));
        }
    }

    /// Warns about comments that were probably meant as a floor division: the text is the rest of an
    /// expression, and all names in it are used elsewhere in the file.
    fn lost_divisions(&mut self) {
        if self.divisions.is_empty() {
            return;
        }
        let names: HashSet<&str> = self
            .tokens
            .iter()
            .filter_map(|t| match &t.kind {
                Tok::Word { text, kw: None, .. } => Some(&**text),
                _ => None,
            })
            .collect();
        let mut found = vec![];
        for &(lo, hi) in &self.divisions {
            let text = &self.src[lo + 2..hi];
            let assigns = text.starts_with('=');
            if !rest_of_expression(text.strip_prefix('=').unwrap_or(text), &names) {
                continue;
            }
            let d = if assigns {
                Diag::warning(
                    self.span(lo, hi),
                    "`//=` starts a comment in this file, as the first `//` does",
                    "`//=` memulai komentar di berkas ini, seperti `//` yang pertama",
                )
                .help("write `x = x div 2`", "tulis `x = x div 2`")
            } else {
                Diag::warning(
                    self.span(lo, hi),
                    "`//` starts a comment in this file, as the first `//` does",
                    "`//` memulai komentar di berkas ini, seperti `//` yang pertama",
                )
                .help("write `div` for floor division: `a div b`", "pakai `div` untuk pembagian bulat: `a div b`")
            };
            found.push(d);
        }
        self.diags.append(&mut found);
    }

    /// Returns true if the comment contains a line break.
    fn block_comment(&mut self, own_line: bool) -> bool {
        let lo = self.pos;
        let line = self.line;
        let col = self.column(lo);
        let hi = match self.rest()[2..].find("*/") {
            Some(i) => lo + 2 + i + 2,
            None => {
                self.error(lo, lo + 2, "this comment is never closed", "komentar ini tidak pernah ditutup");
                self.end
            }
        };
        let text = &self.src[lo..hi];
        for (i, _) in text.match_indices('\n') {
            self.newline(lo + i + 1);
        }
        self.pos = hi;
        self.comments.push(Comment {
            lo: lo as u32,
            hi: hi as u32,
            line,
            end_line: self.line,
            col,
            own_line,
        });
        self.line != line
    }

    /// Reads the next token. `start` is true at the beginning of the file.
    #[inline]
    fn token(&mut self, start: bool) -> Token {
        let t = self.trivia();
        let lo = self.pos;
        let line = self.line;
        let first = t.newline || start;
        let mut col = self.column(lo);
        if first {
            // `/* note */ x = 1` is indented like its comment.
            let mut at = line;
            for c in self.comments.iter().rev().take_while(|_| self.in_fstring == 0) {
                if c.end_line != at {
                    break;
                }
                at = c.line;
                if c.own_line {
                    col = c.col;
                }
            }
            self.indent = col;
        }
        let kind = match self.bytes.get(lo) {
            None => Tok::Eof,
            Some(&b) => self.scan(b),
        };
        Token {
            kind,
            lo: lo as u32,
            hi: self.pos as u32,
            line,
            end_line: self.line,
            col,
            indent: self.indent,
            first,
            joined: t.joined,
            space: t.space || first,
        }
    }

    fn scan(&mut self, b: u8) -> Tok {
        let lo = self.pos;
        if is(b, class::DIGIT) || b == b'.' && self.bytes.get(lo + 1).is_some_and(u8::is_ascii_digit) {
            return self.number();
        }
        if is(b, class::WORD) || !b.is_ascii() && self.peek().is_some_and(is_ident_start) {
            let mut hi = lo;
            while hi < self.end && is(self.bytes[hi], class::WORD) {
                hi += 1;
            }
            if hi < self.end && !self.bytes[hi].is_ascii() {
                hi = self.src[hi..self.end].find(|c| !is_ident_part(c)).map_or(self.end, |i| hi + i);
            }
            let len = hi - lo;
            let text = &self.src[lo..hi];
            if len <= 2 && matches!(self.bytes.get(hi), Some(b'"' | b'\'')) {
                let raw = matches!(text, "r" | "R" | "rf" | "fr" | "Rf" | "rF" | "RF" | "fR" | "Fr" | "FR");
                let fmt = text.contains(['f', 'F']) && (raw || len == 1);
                if raw || fmt {
                    self.pos += len;
                    return self.string(lo, raw, fmt);
                }
                let bytes = matches!(text, "b" | "B" | "br" | "bR" | "Br" | "BR" | "rb" | "rB" | "Rb" | "RB");
                if bytes {
                    self.pos += len;
                    return self.bytes(lo, len == 2);
                }
                if matches!(text, "u" | "U") {
                    self.error(
                        lo,
                        lo + len,
                        format!("strings have no `{text}` prefix"),
                        format!("string tidak mengenal awalan `{text}`"),
                    );
                    self.pos += len;
                    return self.string(lo, false, false);
                }
            }
            self.pos = hi;
            let Word { name, kw, soft, .. } = self.word(text);
            return Tok::Word { text: name, kw, soft };
        }
        if b == b'"' || b == b'\'' {
            return self.string(lo, false, false);
        }
        if let Some((op, len)) = operator(&self.bytes[lo..]) {
            self.pos += len;
            return Tok::Op(op);
        }
        let c = self.peek().unwrap_or_default();
        self.pos += c.len_utf8();
        self.bad_char(c, lo)
    }

    fn bad_char(&mut self, c: char, lo: usize) -> Tok {
        let hi = self.pos;
        // Characters that keyboards and word processors put in place of the ASCII ones.
        let op = match c {
            '（' => Some(Op::LParen),
            '）' => Some(Op::RParen),
            '［' | '【' => Some(Op::LBracket),
            '］' | '】' => Some(Op::RBracket),
            '｛' => Some(Op::LBrace),
            '｝' => Some(Op::RBrace),
            '，' | '、' => Some(Op::Comma),
            '：' => Some(Op::Colon),
            '；' => Some(Op::Semi),
            '＝' => Some(Op::Eq),
            '＋' => Some(Op::Plus),
            '−' | '–' | '—' | '－' => Some(Op::Minus),
            '×' | '＊' => Some(Op::Star),
            '÷' | '／' => Some(Op::Slash),
            '＜' => Some(Op::Lt),
            '＞' => Some(Op::Gt),
            '。' => Some(Op::Dot),
            '≤' => Some(Op::Le),
            '≥' => Some(Op::Ge),
            '≠' => Some(Op::NotEq),
            _ => None,
        };
        if let Some(op) = op {
            let ascii = op.text();
            self.error(lo, hi, format!("`{c}` is not `{ascii}`"), format!("`{c}` bukan `{ascii}`"));
            let d = self.diags.last_mut().expect("just pushed");
            d.help = Some(crate::diag::Msg::new(format!("write `{ascii}`"), format!("tulis `{ascii}`")));
            return Tok::Op(op);
        }
        if matches!(c, '“' | '”' | '„' | '‘' | '’' | '«' | '»' | '「' | '」') {
            // The text up to the closing quote is the string that was meant.
            let line = self.rest().split('\n').next().unwrap_or("");
            if let Some(i) = line.find(['”', '“', '’', '»', '」', '"']) {
                let close = line[i..].chars().next().map_or(1, char::len_utf8);
                self.pos += i + close;
            }
            let d = self.error(
                lo,
                hi,
                format!("`{c}` cannot be used as a quotation mark"),
                format!("`{c}` tidak bisa dipakai sebagai tanda kutip"),
            );
            *d = d.clone().help("use straight quotes: \"text\"", "pakai kutip lurus: \"teks\"");
            return Tok::Bad;
        }
        if c == '`' {
            // A template literal of JavaScript; it may contain line breaks.
            if let Some(i) = self.rest().find('`') {
                for (k, _) in self.rest()[..i].match_indices('\n') {
                    self.newline(self.pos + k + 1);
                }
                self.pos += i + 1;
            }
            let hi = self.pos;
            let d = self.error(lo, hi, "text does not stand between backticks", "teks tidak ditulis di antara tanda petik terbalik");
            *d = d.clone().help(
                "write an f-string: `f\"Hello {name}\"`; over several lines `f\"\"\"...\"\"\"`",
                "tulis f-string: `f\"Halo {nama}\"`; untuk beberapa baris `f\"\"\"...\"\"\"`",
            );
            return Tok::Bad;
        }
        let shown = if c.is_control() { format!("U+{:04X}", c as u32) } else { c.to_string() };
        self.error(lo, hi, format!("unexpected character `{shown}`"), format!("karakter `{shown}` tidak dikenal"));
        Tok::Bad
    }

    // ------------------------------------------------------------ numbers

    fn number(&mut self) -> Tok {
        let lo = self.pos;
        let bytes = &self.bytes[lo..];
        // `0`, `42`: nothing but a few digits.
        let len = bytes.iter().take(19).take_while(|&&b| is(b, class::DIGIT)).count();
        let ends = bytes.get(len).is_none_or(|&b| b.is_ascii() && b != b'.' && !is(b, class::WORD));
        if (1..19).contains(&len) && ends && (len == 1 || bytes[0] != b'0') {
            self.pos += len;
            return Tok::Int(bytes[..len].iter().fold(0, |n, b| n * 10 + (b - b'0') as u64));
        }
        let radix = match bytes {
            [b'0', b'x' | b'X', ..] => 16,
            [b'0', b'b' | b'B', ..] => 2,
            [b'0', b'o' | b'O', ..] => 8,
            _ => 10,
        };
        if radix != 10 {
            let len = self.rest().find(|c| !is_ident_part(c)).unwrap_or(self.rest().len());
            let digits = &self.rest()[2..len];
            self.pos += len;
            let clean: String = digits.chars().filter(|&c| c != '_').collect();
            if clean.is_empty() || digits.ends_with('_') || !clean.chars().all(|c| c.is_digit(radix)) {
                let text = &self.src[lo..self.pos];
                self.error(
                    lo,
                    self.pos,
                    format!("`{text}` is not a valid number"),
                    format!("`{text}` bukan angka yang sah"),
                );
                return Tok::Bad;
            }
            return match u64::from_str_radix(&clean, radix) {
                Ok(v) => Tok::Int(v),
                Err(_) => self.too_large(lo),
            };
        }
        let digits = |mut i: usize| {
            while i < bytes.len() && (bytes[i].is_ascii_digit() || bytes[i] == b'_') {
                i += 1;
            }
            i
        };
        let at = |i: usize| bytes.get(i).copied().unwrap_or(0);
        let mut i = digits(0);
        let mut float = false;
        if at(i) == b'.' && at(i + 1).is_ascii_digit() {
            float = true;
            i = digits(i + 1);
        }
        if matches!(at(i), b'e' | b'E')
            && (at(i + 1).is_ascii_digit() || (matches!(at(i + 1), b'+' | b'-') && at(i + 2).is_ascii_digit()))
        {
            float = true;
            i = digits(i + 2);
        }
        let text = &self.src[lo..lo + i];
        self.pos += i;
        let tail = self.rest().find(|c| !is_ident_part(c)).unwrap_or(self.rest().len());
        // `2j`
        let imag = tail == 1 && self.rest().starts_with(['j', 'J']);
        if imag {
            self.pos += 1;
        }
        if tail > 0 && !imag {
            self.pos += tail;
            let all = &self.src[lo..self.pos];
            let d = self.error(
                lo,
                self.pos,
                format!("`{all}` is neither a number nor a name"),
                format!("`{all}` bukan angka dan bukan nama"),
            );
            *d = d.clone().help("names cannot start with a digit", "nama tidak boleh diawali angka");
            return Tok::Bad;
        }
        // `1.` before something that cannot be a method name or a range is an unfinished float.
        if !float && !imag && self.rest().starts_with('.') && !self.rest()[1..].starts_with(|c| is_ident_start(c) || c == '.') {
            self.pos += 1;
            let d = self.error(
                lo,
                self.pos,
                format!("`{text}.` is not a complete number"),
                format!("`{text}.` bukan angka yang lengkap"),
            );
            *d = d.clone().help(format!("write `{text}.0`"), format!("tulis `{text}.0`"));
            return Tok::Bad;
        }
        if text.ends_with('_') || text.contains("__") || text.contains("_.") {
            self.error(
                lo,
                self.pos,
                "`_` in a number must stand between two digits",
                "`_` dalam angka harus berada di antara dua digit",
            );
            return Tok::Bad;
        }
        let clean: String = text.chars().filter(|&c| c != '_').collect();
        if float || imag {
            return match clean.parse::<f64>() {
                Ok(v) if v.is_finite() && imag => Tok::Imag(v),
                Ok(v) if v.is_finite() => Tok::Float(v),
                _ => self.too_large(lo),
            };
        }
        if clean.len() > 1 && clean.starts_with('0') {
            let value = clean.trim_start_matches('0');
            let value = if value.is_empty() { "0" } else { value };
            let d = self.error(
                lo,
                self.pos,
                "a whole number cannot start with 0",
                "bilangan bulat tidak boleh diawali 0",
            );
            *d = d.clone().help(
                format!("write `{value}` (octal numbers start with `0o`)"),
                format!("tulis `{value}` (bilangan oktal diawali `0o`)"),
            );
            return Tok::Bad;
        }
        match clean.parse::<u64>() {
            Ok(v) => Tok::Int(v),
            Err(_) => self.too_large(lo),
        }
    }

    fn too_large(&mut self, lo: usize) -> Tok {
        self.error(lo, self.pos, "this number is too large", "angka ini terlalu besar");
        Tok::Bad
    }

    // ------------------------------------------------------------ strings

    /// `self.pos` is at the opening quote, `lo` at the prefix.
    fn string(&mut self, lo: usize, raw: bool, fmt: bool) -> Tok {
        let quote = self.peek().unwrap_or('"');
        let triple = self.rest().starts_with(if quote == '"' { "\"\"\"" } else { "'''" });
        self.pos += if triple { 3 } else { 1 };
        let open_hi = self.pos;
        let mut text = String::new();
        let mut parts: Vec<FTok> = vec![];
        loop {
            // Most of a text stands for itself.
            let plain = self.plain(quote as u8, fmt);
            if text.is_empty() && !triple && !fmt && self.bytes.get(self.pos + plain.len()) == Some(&(quote as u8)) {
                self.pos += plain.len() + 1;
                return Tok::Str(plain.into());
            }
            text.push_str(plain);
            self.pos += plain.len();
            let at = self.pos;
            let Some(c) = self.peek() else {
                return self.unclosed_string(lo, open_hi, triple, text, fmt);
            };
            if c == quote {
                if !triple {
                    self.pos += 1;
                    break;
                }
                if self.rest().bytes().take(3).filter(|&b| b == quote as u8).count() == 3 {
                    self.pos += 3;
                    break;
                }
                text.push(c);
                self.pos += 1;
                continue;
            }
            match c {
                '\n' if !triple => return self.unclosed_string(lo, open_hi, triple, text, fmt),
                '\n' => {
                    text.push('\n');
                    self.pos += 1;
                    self.newline(self.pos);
                }
                '\r' if self.rest().starts_with("\r\n") => self.pos += 1,
                '\\' if raw => {
                    text.push('\\');
                    self.pos += 1;
                    match self.peek() {
                        // `rf"C:\{folder}"`
                        Some('{' | '}') if fmt => {}
                        Some(n) if n != '\n' && n != '\r' => {
                            text.push(n);
                            self.pos += n.len_utf8();
                        }
                        _ => {}
                    }
                }
                '\\' => self.escape(at, &mut text),
                '{' if fmt && self.rest().starts_with("{{") => {
                    text.push('{');
                    self.pos += 2;
                }
                '}' if fmt => {
                    self.pos += if self.rest().starts_with("}}") {
                        2
                    } else {
                        let d = self.error(at, at + 1, "single `}` in an f-string", "`}` tunggal di dalam f-string");
                        *d = d.clone().help("write `}}` for a brace in the text", "tulis `}}` untuk kurung kurawal sebagai teks");
                        1
                    };
                    text.push('}');
                }
                '{' if fmt => {
                    self.pos += 1;
                    match self.interpolation(at, triple, raw) {
                        Some(part) => {
                            if let (Some(source), FTok::Expr { tokens, spec, shown }) = part {
                                text.push_str(&source);
                                if !text.is_empty() {
                                    parts.push(FTok::Lit(std::mem::take(&mut text).into()));
                                }
                                parts.push(FTok::Expr { tokens, spec, shown });
                            }
                        }
                        // Already reported. Skip to the closing quote so that the rest of the line
                        // is not read as code.
                        None => {
                            self.skip_string(quote, triple);
                            return Tok::Bad;
                        }
                    }
                }
                c => {
                    text.push(c);
                    self.pos += c.len_utf8();
                }
            }
        }
        if !fmt {
            return Tok::Str(text.into());
        }
        if !text.is_empty() {
            parts.push(FTok::Lit(text.into()));
        }
        Tok::FStr(Rc::new(parts))
    }

    /// The text from here on up to the next character that may mean something.
    fn plain(&self, quote: u8, fmt: bool) -> &'a str {
        let stops = |b: u8| is(b, class::STOP) && (b == quote || matches!(b, b'\\' | b'\n' | b'\r') || fmt && matches!(b, b'{' | b'}'));
        let rest = &self.bytes[self.pos..];
        let len = rest.iter().position(|&b| stops(b)).unwrap_or(rest.len());
        &self.src[self.pos..self.pos + len]
    }

    /// `self.pos` is at the opening quote, `lo` at the prefix with the `b`.
    fn bytes(&mut self, lo: usize, raw: bool) -> Tok {
        let quote = self.pos;
        let Tok::Str(text) = self.string(lo, raw, false) else { return Tok::Bad };
        let source = &self.src[quote..self.pos];
        let bad = if raw { source.char_indices().find(|c| !c.1.is_ascii()) } else { self.beyond_bytes(source) };
        if let Some((i, c)) = bad {
            let (at, size) = (quote + i, c.len_utf8());
            let d = self.error(at, at + size, "a bytes literal holds only ASCII characters", "literal bytes hanya memuat karakter ASCII");
            *d = d.clone().help(
                "write `\\xHH` for other bytes, or `\"...\".encode()` for text",
                "tulis `\\xHH` untuk byte lain, atau `\"...\".encode()` untuk teks",
            );
            return Tok::Bad;
        }
        Tok::Bytes(text)
    }

    /// The first character of a bytes literal that is not one byte: not ASCII, or `\u` and `\U`.
    fn beyond_bytes(&self, source: &str) -> Option<(usize, char)> {
        let mut chars = source.char_indices();
        while let Some((i, c)) = chars.next() {
            if !c.is_ascii() || c == '\\' && matches!(chars.next(), Some((_, 'u' | 'U'))) {
                return Some((i, c));
            }
        }
        None
    }

    fn unclosed_string(
        &mut self,
        lo: usize,
        open_hi: usize,
        triple: bool,
        text: String,
        fmt: bool,
    ) -> Tok {
        let quote = &self.src[lo..open_hi];
        let close = quote.trim_start_matches(|c: char| c.is_ascii_alphabetic()).to_string();
        // `'it's'`: the quote inside the text ended the string too early.
        if let [.., text, word] = self.tokens.as_mut_slice() {
            if !triple && matches!(text.kind, Tok::Str(_)) && word.word().is_some() && text.hi == word.lo && word.hi == lo as u32 {
                let name = word.word().copied();
                word.kind = Tok::Bad;
                if let (Some(n), 0) = (name, self.in_fstring) {
                    // It is no word of the program.
                    let at = self.seen.place(&n, of_bytes(n.as_bytes()));
                    self.seen.slots[at].iter_mut().for_each(|w| w.times -= 1);
                }
                let at = word.lo as usize - 1;
                let d = self.error(at, at + 1, "this quotation mark ends the string", "tanda kutip ini mengakhiri string");
                *d = d.clone().help(
                    format!("inside the text write `\\{close}`, or use the other kind of quotation marks around it"),
                    format!("di dalam teks tulis `\\{close}`, atau pakai jenis tanda kutip yang lain di sekelilingnya"),
                );
                return Tok::Bad;
            }
        }
        let d = self.error(lo, open_hi, UNCLOSED, "string ini tidak pernah ditutup");
        if triple {
            *d = d.clone().help(format!("add `{close}` at its end"), format!("tambahkan `{close}` di ujungnya"));
        } else {
            *d = d.clone().help(
                format!("add `{close}` at the end of the text; strings over several lines need `\"\"\"`"),
                format!("tambahkan `{close}` di ujung teks; string beberapa baris memakai `\"\"\"`"),
            );
        }
        if fmt {
            Tok::Bad
        } else {
            Tok::Str(text.into())
        }
    }

    /// Moves behind the closing quote, or to the end of the line if there is none.
    fn skip_string(&mut self, quote: char, triple: bool) {
        let rest = self.rest();
        if triple {
            let q: String = std::iter::repeat(quote).take(3).collect();
            let len = rest.find(&q).map_or(rest.len(), |i| i + 3);
            for (i, _) in rest[..len].match_indices('\n') {
                self.newline(self.pos + i + 1);
            }
            self.pos += len;
        } else {
            let line = rest.split('\n').next().unwrap_or("");
            self.pos += line.rfind(quote).map_or(line.len(), |i| i + 1);
        }
    }

    fn escape(&mut self, at: usize, out: &mut String) {
        self.pos += 1;
        let Some(c) = self.peek() else { return };
        self.pos += c.len_utf8();
        let simple = match c {
            'n' => '\n',
            't' => '\t',
            'r' => '\r',
            '0'..='7' => return self.octal_escape(at, out),
            '\\' => '\\',
            '"' => '"',
            '\'' => '\'',
            'a' => '\x07',
            'b' => '\x08',
            'f' => '\x0c',
            'v' => '\x0b',
            '\n' => {
                self.newline(self.pos);
                return;
            }
            '\r' if self.peek() == Some('\n') => {
                self.pos += 1;
                self.newline(self.pos);
                return;
            }
            'x' => return self.hex_escape(at, 2, out),
            'u' if self.peek() == Some('{') => return self.braced_escape(at, out),
            'u' => return self.hex_escape(at, 4, out),
            'U' => return self.hex_escape(at, 8, out),
            c => {
                out.push(c);
                let shown = c.escape_default().to_string();
                let d = self.error(
                    at,
                    self.pos,
                    format!("unknown escape `\\{shown}`"),
                    format!("escape `\\{shown}` tidak dikenal"),
                );
                *d = d.clone().help(
                    "write `\\\\` for a backslash, or put `r` before the string",
                    "tulis `\\\\` untuk garis miring terbalik, atau beri awalan `r` pada string",
                );
                return;
            }
        };
        out.push(simple);
    }

    /// One to three digits, the first of which is read already: `\0`, `\033`.
    fn octal_escape(&mut self, at: usize, out: &mut String) {
        self.pos -= 1;
        let digits: String = self.rest().chars().take(3).take_while(|c| ('0'..='7').contains(c)).collect();
        self.pos += digits.len();
        let value = u32::from_str_radix(&digits, 8).unwrap_or(0);
        if value > 0xFF {
            self.error(at, self.pos, format!("`\\{digits}` is more than one byte"), format!("`\\{digits}` lebih dari satu byte"));
        }
        out.extend(char::from_u32(value));
    }

    fn hex_escape(&mut self, at: usize, len: usize, out: &mut String) {
        let digits: String = self.rest().chars().take(len).take_while(char::is_ascii_hexdigit).collect();
        self.pos += digits.len();
        if digits.len() < len {
            self.error(
                at,
                self.pos,
                format!("this escape needs {len} hexadecimal digits"),
                format!("escape ini memerlukan {len} digit heksadesimal"),
            );
            return;
        }
        self.code_point(at, u32::from_str_radix(&digits, 16).ok(), out);
    }

    fn braced_escape(&mut self, at: usize, out: &mut String) {
        let body: &str = &self.rest()[1..];
        let digits: String = body.chars().take_while(char::is_ascii_hexdigit).collect();
        self.pos += 1 + digits.len();
        if digits.is_empty() || self.peek() != Some('}') {
            self.error(
                at,
                self.pos,
                "this escape is written `\\u{1F600}`",
                "escape ini ditulis seperti `\\u{1F600}`",
            );
            return;
        }
        self.pos += 1;
        self.code_point(at, u32::from_str_radix(&digits, 16).ok(), out);
    }

    fn code_point(&mut self, at: usize, code: Option<u32>, out: &mut String) {
        match code.and_then(char::from_u32) {
            Some(c) => out.push(c),
            None => {
                self.error(at, self.pos, "this is not a Unicode character", "ini bukan karakter Unicode");
            }
        }
    }

    /// Reads `expr}` of an f-string; `open` is the position of `{`. Returns the text shown before
    /// the value (for `{x=}`) and the tokens.
    #[allow(clippy::type_complexity)]
    fn interpolation(&mut self, open: usize, triple: bool, raw: bool) -> Option<(Option<String>, FTok)> {
        if self.in_fstring >= MAX_FSTRING_DEPTH {
            self.error(open, open + 1, "f-strings are nested too deeply", "f-string bersarang terlalu dalam");
            return None;
        }
        let outer = std::mem::take(&mut self.tokens);
        let saved_line = (self.line, self.col_pos, self.col, self.indent);
        let diags = self.diags.len();
        self.in_fstring += 1;
        let mut depth = 0usize;
        let mut shown = None;
        let lo = self.pos;
        // Position behind the tokens and the character that ended them.
        let end = loop {
            let before = self.pos;
            let t = self.token(false);
            // `//` or `#` swallowed the closing brace, or the line ended.
            if t.is_eof() || (t.first && !triple) {
                break None;
            }
            let rest = &self.src[t.hi as usize..self.end];
            match t.op() {
                Some(Op::RBrace) if depth == 0 => break Some((before, t.lo as usize)),
                Some(Op::Colon) if depth == 0 => break Some((before, t.lo as usize)),
                // `:=` and `?:`-like pairs do not exist here, so `{x:=^9}` is a format.
                Some(Op::ColonEq) if depth == 0 => {
                    self.pos = t.lo as usize + 1;
                    break Some((before, t.lo as usize));
                }
                Some(Op::Eq) if depth == 0 && rest.trim_start().starts_with(['}', ':', '!']) => {
                    let until = self.end - rest.trim_start().len();
                    shown = Some(self.src[lo..until].to_string());
                    self.pos = until;
                    match rest.trim_start().chars().next() {
                        // `{x=!s}`
                        Some('!') => continue,
                        // `{x=}` shows a text with its quotes.
                        Some('}') => {
                            let part = |kind| Token { kind, hi: t.lo, ..t.clone() };
                            self.tokens.extend([part(Tok::Op(Op::Bang)), part(Tok::Word { text: "r".into(), kw: None, soft: false })]);
                        }
                        _ => {}
                    }
                    let close = self.token(false);
                    break Some((t.lo as usize, close.lo as usize));
                }
                Some(op) if op.is_opener() => depth += 1,
                Some(op) if op.is_closer() => depth = depth.saturating_sub(1),
                _ => {}
            }
            self.tokens.push(t);
        };
        self.in_fstring -= 1;
        let mut tokens = std::mem::replace(&mut self.tokens, outer);
        let Some((code_end, close)) = end else {
            let comment = self.src[lo..self.pos].split('\n').next().unwrap_or("").contains("//");
            self.diags.truncate(diags);
            let d = self.error(
                open,
                open + 1,
                "this `{` in the f-string is never closed",
                "`{` di dalam f-string ini tidak pernah ditutup",
            );
            *d = if comment {
                d.clone().help(
                    "`//` starts a comment; write `div` for floor division",
                    "`//` memulai komentar; pakai `div` untuk pembagian bulat",
                )
            } else {
                d.clone().help("write `{{` for a brace in the text", "tulis `{{` untuk kurung kurawal sebagai teks")
            };
            self.pos = lo;
            (self.line, self.col_pos, self.col, self.indent) = saved_line;
            return None;
        };
        if tokens.is_empty() {
            self.error(open, self.pos, "there is no expression inside `{}`", "tidak ada ekspresi di dalam `{}`");
            let d = self.diags.last_mut().expect("just pushed");
            d.help = Some(crate::diag::Msg::new("write `{{}}` for braces in the text", "tulis `{{}}` untuk kurung kurawal sebagai teks"));
        }
        let eof_at = code_end as u32;
        let (line, col) = tokens.last().map_or((self.line, 0), |t| (t.end_line, t.col));
        tokens.push(Token {
            kind: Tok::Eof,
            lo: eof_at,
            hi: eof_at,
            line,
            end_line: line,
            col,
            indent: self.indent,
            first: false,
            joined: false,
            space: false,
        });
        let mut parts = vec![];
        if self.src[close..].starts_with(':') {
            let mut text = String::new();
            loop {
                let rest = &self.src[self.pos..self.end];
                let len = rest.find(|c| matches!(c, '}' | '{' | '\n') || c == '\\' && !raw).unwrap_or(rest.len());
                let stop = rest[len..].chars().next();
                let at = self.pos;
                self.pos += len;
                text.push_str(&rest[..len]);
                // `f"{day:%d\t%m}"`
                if stop == Some('\\') {
                    self.escape(self.pos, &mut text);
                    continue;
                }
                if !text.is_empty() {
                    parts.push(FTok::Lit(std::mem::take(&mut text).into()));
                }
                match stop {
                    Some('}') => {
                        self.pos += 1;
                        break;
                    }
                    Some('{') => {
                        self.pos += 1;
                        parts.push(self.interpolation(self.pos - 1, triple, raw)?.1);
                    }
                    _ => {
                        self.error(open, at, "this `{` in the f-string is never closed", "`{` di dalam f-string ini tidak pernah ditutup");
                        return None;
                    }
                }
            }
        }
        let spec = match &parts[..] {
            [] => Spec::None,
            [FTok::Lit(s)] => Spec::Text(s.clone()),
            _ => Spec::Parts(parts),
        };
        let is_shown = shown.is_some();
        Some((shown.or(Some(String::new())), FTok::Expr { tokens, spec, shown: is_shown }))
    }
}

/// The operator at the start of the text and its length: the longest one that fits.
fn operator(text: &[u8]) -> Option<(Op, usize)> {
    use Op::*;
    let at = |i: usize| text.get(i).copied().unwrap_or(0);
    let (second, third) = (at(1), at(2));
    Some(match (at(0), second) {
        (b'(', _) => (LParen, 1),
        (b')', _) => (RParen, 1),
        (b'[', _) => (LBracket, 1),
        (b']', _) => (RBracket, 1),
        (b'{', _) => (LBrace, 1),
        (b'}', _) => (RBrace, 1),
        (b',', _) => (Comma, 1),
        (b';', _) => (Semi, 1),
        (b'.', b'.') if third == b'.' => (Ellipsis, 3),
        (b'.', _) => (Dot, 1),
        (b':', b'=') => (ColonEq, 2),
        (b':', _) => (Colon, 1),
        (b'=', b'=') if third == b'=' => (EqEqEq, 3),
        (b'=', b'=') => (EqEq, 2),
        (b'=', b'>') => (FatArrow, 2),
        (b'=', _) => (Eq, 1),
        (b'!', b'=') if third == b'=' => (NotEqEq, 3),
        (b'!', b'=') => (NotEq, 2),
        (b'!', _) => (Bang, 1),
        (b'<', b'<') if third == b'=' => (ShlEq, 3),
        (b'<', b'<') => (Shl, 2),
        (b'<', b'=') => (Le, 2),
        (b'<', b'>') => (LtGt, 2),
        (b'<', _) => (Lt, 1),
        (b'>', b'>') if third == b'=' => (ShrEq, 3),
        (b'>', b'>') => (Shr, 2),
        (b'>', b'=') => (Ge, 2),
        (b'>', _) => (Gt, 1),
        (b'+', b'+') => (PlusPlus, 2),
        (b'+', b'=') => (PlusEq, 2),
        (b'+', _) => (Plus, 1),
        (b'-', b'-') => (MinusMinus, 2),
        (b'-', b'=') => (MinusEq, 2),
        (b'-', b'>') => (Arrow, 2),
        (b'-', _) => (Minus, 1),
        (b'*', b'*') if third == b'=' => (StarStarEq, 3),
        (b'*', b'*') => (StarStar, 2),
        (b'*', b'=') => (StarEq, 2),
        (b'*', _) => (Star, 1),
        (b'/', b'/') if third == b'=' => (SlashSlashEq, 3),
        (b'/', b'/') => (SlashSlash, 2),
        (b'/', b'=') => (SlashEq, 2),
        (b'/', _) => (Slash, 1),
        (b'%', b'=') => (PercentEq, 2),
        (b'%', _) => (Percent, 1),
        (b'&', b'=') => (AmpEq, 2),
        (b'&', b'&') => (AndAnd, 2),
        (b'&', _) => (Amp, 1),
        (b'|', b'=') => (PipeEq, 2),
        (b'|', b'|') => (OrOr, 2),
        (b'|', b'>') => (PipeTo, 2),
        (b'|', _) => (Pipe, 1),
        (b'^', b'=') => (CaretEq, 2),
        (b'^', _) => (Caret, 1),
        (b'?', b'?') if third == b'=' => (CoalesceEq, 3),
        (b'?', b'?') => (Coalesce, 2),
        (b'?', b'.') => (QDot, 2),
        (b'?', _) => (Question, 1),
        (b'~', _) => (Tilde, 1),
        (b'@', _) => (At, 1),
        _ => return None,
    })
}

/// Partner of every opening bracket, found before parsing so that errors point to the bracket that
/// was left open. Closers without a partner are reported; braces are removed from the tokens then, the
/// others become `Bad`, which stands for the operand that may be missing.
pub(crate) const NO_PAIR: u32 = u32::MAX;

const UNCLOSED: &str = "this string is never closed";

pub(crate) fn match_brackets(tokens: &mut Vec<Token>, file: FileId, diags: &mut Vec<Diag>) -> Vec<u32> {
    let span = |t: &Token| Span { file, lo: t.lo, hi: t.hi };
    let mut pairs = vec![NO_PAIR; tokens.len()];
    let mut stack: Vec<usize> = vec![];
    let mut unmatched: Vec<usize> = vec![];
    let mut unclosed: Vec<(usize, Option<usize>)> = vec![];
    // `[1, 2)`: the closer that stands where the one of this opener belongs.
    let mut wrong: HashMap<usize, usize> = HashMap::default();
    // `print("abc)`: the string took the closer, and that is the error to show.
    let torn: HashSet<u32> = diags.iter().filter(|d| d.msg.en == UNCLOSED).map(|d| d.span.lo).collect();
    let torn: HashMap<u32, u32> = match torn.is_empty() {
        true => HashMap::default(),
        false => tokens.iter().filter(|t| torn.contains(&t.lo)).map(|t| (t.line, t.lo)).collect(),
    };
    for i in 0..tokens.len() {
        let t = &tokens[i];
        if t.first && t.hard_kw().is_some_and(Kw::starts_statement) {
            // `def`, `return`, ... cannot continue an expression.
            while let Some(&o) = stack.last() {
                if tokens[o].is(Op::LBrace) {
                    break;
                }
                stack.pop();
                unclosed.push((o, None));
            }
        }
        if t.first && !t.op().is_some_and(Op::is_closer) {
            // After `xs = [1, 2)` a new statement begins: its `]` is not the missing one.
            while let Some(&o) = stack.last().filter(|&&o| wrong.contains_key(&o) && t.col <= tokens[o].indent) {
                stack.pop();
                unclosed.push((o, None));
            }
        }
        let Some(op) = t.op() else { continue };
        if op.is_opener() {
            stack.push(i);
        } else if op.is_closer() {
            let fits = |&o: &usize| tokens[o].op().is_some_and(|open| op.closes(open));
            if stack.last().is_some_and(fits) {
                let o = stack.pop().expect("checked");
                pairs[o] = i as u32;
            } else if let Some(at) = stack.iter().rposition(fits) {
                // Closing an outer bracket: everything opened since then was left open.
                for o in stack.drain(at + 1..) {
                    unclosed.push((o, Some(i)));
                }
                pairs[stack.pop().expect("checked")] = i as u32;
            } else {
                unmatched.push(i);
                if let Some(&o) = stack.last().filter(|&&o| !tokens[o].is(Op::LBrace) || tokens[o].line == t.line) {
                    wrong.entry(o).or_insert(i);
                }
            }
        }
    }
    unclosed.extend(stack.into_iter().map(|o| (o, None)));
    unclosed.sort();
    // One missing bracket often leaves several open; the innermost of a run is the one to blame.
    let mut shown = 0;
    let mut told: HashSet<usize> = HashSet::default();
    for (k, &(o, closer)) in unclosed.iter().enumerate() {
        let text = tokens[o].op().map_or("", Op::text);
        let close = match text {
            "(" => ")",
            "[" => "]",
            _ => "}",
        };
        if torn.get(&tokens[o].line).is_some_and(|lo| *lo > tokens[o].lo) {
            continue;
        }
        if shown == 3 || (text == "{" && k > 0 && tokens[unclosed[k - 1].0].is(Op::LBrace)) {
            continue;
        }
        shown += 1;
        let mut d = Diag::error(
            span(&tokens[o]),
            format!("this `{text}` is never closed"),
            format!("`{text}` ini tidak pernah ditutup"),
        );
        if let Some(c) = closer {
            let found = tokens[c].op().map_or("", Op::text);
            d = d.note(
                span(&tokens[c]),
                format!("expected `{close}` before this `{found}`"),
                format!("seharusnya ada `{close}` sebelum `{found}` ini"),
            );
        } else if let Some(&c) = wrong.get(&o) {
            let found = tokens[c].op().map_or("", Op::text);
            told.insert(c);
            d = d.note(
                span(&tokens[c]),
                format!("expected `{close}` instead of this `{found}`"),
                format!("seharusnya `{close}`, bukan `{found}` ini"),
            );
        }
        if text == "{" {
            // A block whose `}` stands further left than its header probably took the brace of an
            // outer block.
            let suspect = pairs.iter().enumerate().skip(o + 1).find(|(i, &c)| {
                c != NO_PAIR
                    && tokens[*i].is(Op::LBrace)
                    && tokens[c as usize].first
                    && tokens[c as usize].col < tokens[*i].indent
            });
            if let Some((i, &c)) = suspect {
                d = d
                    .note(
                        span(&tokens[i]),
                        "maybe the `}` of this block is missing",
                        "mungkin `}` milik blok ini yang hilang",
                    )
                    .note(
                        span(&tokens[c as usize]),
                        "because it is closed by this one, which stands further left",
                        "karena ditutup oleh yang ini, yang letaknya lebih ke kiri",
                    );
            }
        }
        diags.push(d);
    }
    for &i in unmatched.iter().filter(|i| !told.contains(i)).take(3) {
        let text = tokens[i].op().map_or("", Op::text);
        diags.push(Diag::error(
            span(&tokens[i]),
            format!("`{text}` closes nothing"),
            format!("`{text}` tidak punya pasangan pembuka"),
        ));
    }
    unmatched.retain(|&i| {
        let brace = tokens[i].is(Op::RBrace);
        if !brace {
            tokens[i].kind = Tok::Bad;
        }
        brace
    });
    if !unmatched.is_empty() {
        // Indices shift when tokens are removed.
        let mut removed = vec![0u32; tokens.len() + 1];
        let mut n = 0;
        let mut gone = unmatched.iter().peekable();
        for (i, r) in removed.iter_mut().enumerate() {
            *r = n;
            if gone.next_if(|&&g| g == i).is_some() {
                n += 1;
            }
        }
        let is_gone: Vec<bool> = (0..tokens.len()).map(|i| removed[i + 1] > removed[i]).collect();
        for p in pairs.iter_mut().filter(|p| **p != NO_PAIR) {
            *p -= removed[*p as usize];
        }
        // The token behind a removed one inherits its line start.
        for i in (0..tokens.len() - 1).rev() {
            if is_gone[i] && tokens[i].first && !tokens[i + 1].first {
                tokens[i + 1].first = true;
                tokens[i + 1].col = tokens[i].col;
            }
        }
        let mut i = 0;
        tokens.retain(|_| {
            i += 1;
            !is_gone[i - 1]
        });
        let mut i = 0;
        pairs.retain(|_| {
            i += 1;
            !is_gone[i - 1]
        });
    }
    pairs
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lexed(src: &str) -> Lexed {
        lex(src, FileId(0), &Words::new(None))
    }
    fn kinds(src: &str) -> Vec<Tok> {
        let l = lexed(src);
        assert!(l.diags.is_empty(), "{src}: {:?}", l.diags);
        l.tokens.into_iter().map(|t| t.kind).filter(|k| *k != Tok::Eof).collect()
    }
    fn messages(src: &str) -> Vec<String> {
        lexed(src).diags.iter().map(|d| d.msg.en.clone()).collect()
    }

    #[test]
    fn longest_operators() {
        let chars: Vec<char> = crate::token::OPS.iter().flat_map(|o| o.0.chars()).chain(['a', ' ']).collect();
        for a in &chars {
            for b in &chars {
                for c in &chars {
                    let text = format!("{a}{b}{c}");
                    let want = crate::token::OPS.iter().find(|o| text.starts_with(o.0)).map(|o| (o.1, o.0.len()));
                    assert_eq!(operator(text.as_bytes()), want, "{text}");
                }
            }
        }
    }

    #[test]
    fn words_are_counted() {
        let l = lexed("a b a f'{a} {c}' 'x'b'");
        let times = |n: &str| l.words.iter().find(|w| *w.0 == *n).map_or(0, |w| w.1);
        assert_eq!([times("a"), times("b"), times("c")], [2, 1, 0]);
        let text: String = (0..3000).map(|i| format!("n{} ", i % 1000)).collect();
        assert!(lexed(&text).words.iter().filter(|w| w.1 == 3).count() == 1000);
    }

    #[test]
    fn numbers() {
        assert_eq!(kinds("0 1_000 0xfF 0b1_0 0o17"), [0, 1000, 255, 2, 15].map(Tok::Int));
        assert_eq!(kinds("1.5 1e3 1E-2 2.5e+3 .25 1_0.0_1"), [1.5, 1000.0, 0.01, 2500.0, 0.25, 10.01].map(Tok::Float));
        assert_eq!(kinds("1.abs")[..2], [Tok::Int(1), Tok::Op(Op::Dot)]);
        assert_eq!(kinds("1..2").len(), 3);
        for bad in ["1_", "1__0", "0x", "0b12", "0o8", "1e", "1.5.5x", "007", "1abc", "18446744073709551616", "1e999"] {
            let l = lexed(bad);
            assert!(!l.diags.is_empty() || l.tokens.len() > 2, "{bad} was accepted: {:?}", l.tokens);
        }
        assert_eq!(kinds("18446744073709551615"), [Tok::Int(u64::MAX)]);
    }

    #[test]
    fn strings() {
        assert_eq!(kinds(r#""a\tb\"" 'c"\'' r"\n" '''x'y'''"#), ["a\tb\"", "c\"'", "\\n", "x'y"].map(|s| Tok::Str(s.into())));
        assert_eq!(kinds(r#""\0\r\x7f\u00e9\u{1F600}""#), [Tok::Str("\0\r\x7f\u{e9}\u{1F600}".into())]);
        assert_eq!(kinds(r#"b"a\xff\n" rb'\n' b '''c'''"#)[..2], ["a\u{ff}\n", "\\n"].map(|s| Tok::Bytes(s.into())));
        for bad in ["'\\u{110000}'", "'\\u{d800}'", "'\\ud800'", "'\\x4'", "'\\u12'", "'\\u{}'", "'\\u{12'", "'a", "\"\"\"a\"\"", "'\\"] {
            assert_eq!(messages(bad).len(), 1, "{bad}: {:?}", messages(bad));
        }
    }

    #[test]
    fn comments() {
        let l = lexed("# a\nx # b\n// c\ny /* d\n e */ z // f\n\"# no\"");
        let found: Vec<(u32, bool)> = l.comments.iter().map(|c| (c.line, c.own_line)).collect();
        assert_eq!(found, [(1, true), (2, false), (3, true), (4, false), (5, false)]);
        assert!(l.diags.is_empty());
        assert_eq!(messages("/* a /* b */"), [] as [&str; 0]);
        assert_eq!(messages("x /* a"), ["this comment is never closed"]);
    }

    #[test]
    fn floor_division_habit() {
        for warned in [
            "x = 7 // 2", "x = f(a) // 2\n", "x //= 2", "print(7 // 2)", "x = a//b\nb = 1", "f(a, b): return a // b", "if n // k == 0:\nk = 1",
            "m = (lo + hi) // 2", "x = a // len(b)\nlen = b", "x = a // b.size\nb = 1", "x = a // (b + 1)\nb = 1",
        ] {
            assert_eq!(lexed(&format!("// a comment\n{warned}")).diags.len(), 1, "{warned}");
            let l = lexed(warned);
            assert!(l.comments.is_empty() && l.diags.is_empty(), "{warned}");
        }
        for fine in ["// 2", "x = 7 // seven", "x = a // b", "x = 7 // 2 is not enough", "x = 7 # 2", "} // 2", "x = 1 //",
            "b = 1  // b", "b = 1 //b", "b = 1 // b c", "b = 1 // b, c", "b = 1 // (b", "b = 1 // -"] {
            let commented = format!("// a comment\n{fine}");
            assert!(lexed(&commented).diags.is_empty(), "{fine}: {:?}", messages(&commented));
        }
        for comment in ["// 2", "x = 7 // seven apples", "x = 7 // 2 is not enough", "} // 2", "x = 1 //", "f(a, // first\n b)", "x = 1 // ----",
            "x = 1 // note: b", "if a: // b", "x = [1,\n // one\n 2]"] {
            let l = lexed(comment);
            assert!(l.comments.len() == 1 && l.diags.is_empty(), "{comment}");
        }
        assert_eq!(messages("x = 7 // seven"), ["`//` divides here, as in Python"]);
    }

    #[test]
    fn layout_facts() {
        let l = lexed("if a:\n\tb\n  \tc\n    d \\\n  e\nf\r\n  g");
        let found: Vec<(bool, u32, u32)> = l.tokens.iter().map(|t| (t.first, t.col, t.line)).collect();
        assert_eq!(found[3..6], [(true, 4, 2), (true, 4, 3), (true, 4, 4)]);
        assert_eq!((found[6].0, l.tokens[6].joined), (false, true));
        assert_eq!(found[7..9], [(true, 0, 6), (true, 2, 7)]);
        assert_eq!(lexed("/* a\n b */ x").tokens[0].col, 0);
        assert_eq!(lexed("\u{feff}x").tokens[0].col, 0);
    }

    #[test]
    fn unicode_names() {
        assert_eq!(kinds("größe 変数 _x x1 été").len(), 5);
        assert_eq!(messages("a \u{a0}b"), [] as [&str; 0]);
        assert_eq!(messages("$"), ["unexpected character `$`"]);
        assert_eq!(messages("x\u{0}").len(), 1);
    }

    #[test]
    fn first_line() {
        for (text, want) in [
            ("#lang es", Some("es")),
            ("# lang: es\nx", Some("es")),
            ("# bahasa: jv", Some("jv")),
            ("#!/usr/bin/env wear\n#lang ja", Some("ja")),
            ("# language is fun", None),
            ("x\n#lang es", None),
            ("", None),
        ] {
            assert_eq!(directive(text).map(|d| d.2), want, "{text}");
        }
    }
}
