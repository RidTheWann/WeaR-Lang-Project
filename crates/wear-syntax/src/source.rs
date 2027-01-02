//! Source files and byte spans.

use crate::diag::Lang;
use crate::dialect::{self, Words};
use crate::lexer::{self, Lexed};
use std::borrow::Cow;
use std::ops::Deref;
use std::sync::OnceLock;

/// Index of a file inside a [`SourceMap`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct FileId(pub u32);

/// Half-open byte range `lo..hi` inside one source file.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Span {
    pub file: FileId,
    pub lo: u32,
    pub hi: u32,
}

impl Span {
    pub fn new(file: FileId, lo: usize, hi: usize) -> Self {
        Span { file, lo: lo as u32, hi: hi as u32 }
    }

    /// Smallest span that covers both `self` and `other` (same file).
    pub fn to(self, other: Span) -> Span {
        Span { file: self.file, lo: self.lo.min(other.lo), hi: self.hi.max(other.hi) }
    }
}

#[derive(Clone, Debug)]
pub struct SourceFile {
    /// Path as shown to the user (`main.wr`, `<std>/math.wr`).
    pub path: String,
    pub text: Cow<'static, str>,
    /// Byte offset of the start of every line.
    pub line_starts: LineStarts,
}

/// A list that is made when somebody asks for it, if the text is a part of the compiler: almost no program needs the
/// lines of the library.
#[derive(Clone, Debug)]
pub struct LineStarts {
    list: OnceLock<Vec<u32>>,
    text: &'static str,
}

impl LineStarts {
    fn find(text: &str) -> Vec<u32> {
        /// A byte in every place.
        const EACH: u64 = 0x0101_0101_0101_0101;
        let mut all = Vec::with_capacity(text.len() / 32 + 1);
        all.push(0);
        let (words, rest) = text.as_bytes().as_chunks::<8>();
        for (i, w) in words.iter().enumerate() {
            let w = u64::from_le_bytes(*w) ^ (b'\n' as u64 * EACH);
            // The top bit of every byte that is 0 now.
            let mut found = !((w & 0x7f * EACH) + 0x7f * EACH | w | 0x7f * EACH);
            while found != 0 {
                all.push((i * 8) as u32 + found.trailing_zeros() / 8 + 1);
                found &= found - 1;
            }
        }
        let before = words.len() * 8;
        all.extend((0..rest.len()).filter(|i| rest[*i] == b'\n').map(|i| (before + i) as u32 + 1));
        all
    }
}

impl Deref for LineStarts {
    type Target = Vec<u32>;
    fn deref(&self) -> &Vec<u32> {
        self.list.get_or_init(|| LineStarts::find(self.text))
    }
}

/// All files taking part in one compilation.
#[derive(Clone, Debug, Default)]
pub struct SourceMap {
    pub files: Vec<SourceFile>,
}

impl SourceMap {
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds a file. A leading UTF-8 byte order mark is dropped.
    pub fn add(&mut self, path: impl Into<String>, text: impl Into<String>) -> FileId {
        let mut text: String = text.into();
        if text.starts_with('\u{feff}') {
            text.drain(..'\u{feff}'.len_utf8());
        }
        let line_starts = LineStarts { list: LineStarts::find(&text).into(), text: "" };
        self.push(SourceFile { path: path.into(), text: text.into(), line_starts })
    }

    /// Adds a file that is a part of the compiler.
    pub fn add_static(&mut self, path: impl Into<String>, text: &'static str) -> FileId {
        self.push(SourceFile { path: path.into(), text: text.into(), line_starts: LineStarts { list: OnceLock::new(), text } })
    }

    fn push(&mut self, file: SourceFile) -> FileId {
        self.files.push(file);
        FileId(self.files.len() as u32 - 1)
    }

    /// The language for messages about a file, see [`dialect::detect`]. If the words of the file had to be read for
    /// that, they come along, so that the parser need not read them again.
    pub fn language(&self, file: FileId) -> (Lang, Option<Lexed>) {
        let text = &self.file(file).text;
        if let Some(lang) = dialect::said(text) {
            return (lang, None);
        }
        let read = lexer::lex(text, file, &Words::new(None));
        (dialect::of_words(&read), Some(read))
    }

    pub fn file(&self, id: FileId) -> &SourceFile {
        &self.files[id.0 as usize]
    }

    /// 1-based line and 1-based column (counted in characters) of a byte offset.
    pub fn line_col(&self, file: FileId, offset: u32) -> (usize, usize) {
        let f = self.file(file);
        let line = match f.line_starts.binary_search(&offset) {
            Ok(i) => i,
            Err(i) => i - 1,
        };
        let start = f.line_starts[line] as usize;
        let end = (offset as usize).min(f.text.len());
        let col = f.text.get(start..end).map_or(0, |s| s.chars().count());
        (line + 1, col + 1)
    }

    /// Text of a 1-based line without its line terminator.
    pub fn line_text(&self, file: FileId, line: usize) -> &str {
        let f = self.file(file);
        let start = f.line_starts[line - 1] as usize;
        let end = f.line_starts.get(line).map_or(f.text.len(), |&e| e as usize);
        f.text[start..end].trim_end_matches(['\n', '\r'])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_line_start_is_found() {
        let text = "a = 1\r\n\n\n  # \u{a}\u{8a}\u{10a}é\n\"\"\"\n\n0123456789\n\x0b\x0c\x09\n\u{8f}\n".repeat(3);
        for lo in (0..40).filter(|i| text.is_char_boundary(*i)) {
            for hi in (lo..=text.len()).filter(|i| text.is_char_boundary(*i)) {
                let text = &text[lo..hi];
                let mut all = vec![0];
                all.extend(text.match_indices('\n').map(|(i, _)| i as u32 + 1));
                assert_eq!(LineStarts::find(text), all, "{text:?}");
            }
        }
    }
}
