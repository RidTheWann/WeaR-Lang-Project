//! Diagnostics. Every message exists in English and Indonesian.

use crate::source::{SourceMap, Span};
use std::borrow::Cow;
use std::fmt::Write;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Lang {
    #[default]
    En,
    Id,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Severity {
    Error,
    Warning,
}

/// A message in both supported languages.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Msg {
    pub en: String,
    pub id: String,
}

impl Msg {
    pub fn new(en: impl Into<String>, id: impl Into<String>) -> Self {
        Msg { en: en.into(), id: id.into() }
    }
    pub fn get(&self, lang: Lang) -> &str {
        match lang {
            Lang::En => &self.en,
            Lang::Id => &self.id,
        }
    }
}

#[derive(Clone, Debug)]
pub struct Diag {
    pub severity: Severity,
    pub span: Span,
    pub msg: Msg,
    /// Secondary locations, each with its own message.
    pub notes: Vec<(Span, Msg)>,
    /// How to fix it.
    pub help: Option<Msg>,
}

impl Diag {
    pub fn error(span: Span, en: impl Into<String>, id: impl Into<String>) -> Self {
        Diag { severity: Severity::Error, span, msg: Msg::new(en, id), notes: vec![], help: None }
    }
    pub fn warning(span: Span, en: impl Into<String>, id: impl Into<String>) -> Self {
        Diag { severity: Severity::Warning, ..Diag::error(span, en, id) }
    }
    pub fn note(mut self, span: Span, en: impl Into<String>, id: impl Into<String>) -> Self {
        self.notes.push((span, Msg::new(en, id)));
        self
    }
    pub fn help(mut self, en: impl Into<String>, id: impl Into<String>) -> Self {
        self.help = Some(Msg::new(en, id));
        self
    }
    pub fn is_error(&self) -> bool {
        self.severity == Severity::Error
    }

    /// Renders the diagnostic with the offending source line and a caret.
    pub fn render(&self, map: &SourceMap, lang: Lang, color: bool) -> String {
        let (red, yellow, blue, bold, reset) = if color {
            ("\x1b[31m", "\x1b[33m", "\x1b[34m", "\x1b[1m", "\x1b[0m")
        } else {
            ("", "", "", "", "")
        };
        let (label, tint) = match (self.severity, lang) {
            (Severity::Error, Lang::En) => ("error", red),
            (Severity::Error, Lang::Id) => ("galat", red),
            (Severity::Warning, Lang::En) => ("warning", yellow),
            (Severity::Warning, Lang::Id) => ("peringatan", yellow),
        };
        let mut out = String::new();
        let _ = writeln!(out, "{bold}{tint}{label}{reset}{bold}: {}{reset}", self.msg.get(lang));
        snippet(&mut out, map, self.span, tint, blue, reset);
        for (span, msg) in &self.notes {
            let label = if lang == Lang::Id { "catatan" } else { "note" };
            let _ = writeln!(out, "{bold}{label}{reset}: {}", msg.get(lang));
            snippet(&mut out, map, *span, blue, blue, reset);
        }
        if let Some(h) = &self.help {
            let label = if lang == Lang::Id { "saran" } else { "help" };
            let _ = writeln!(out, "{bold}{label}{reset}: {}", h.get(lang));
        }
        out
    }
}

fn snippet(out: &mut String, map: &SourceMap, span: Span, tint: &str, blue: &str, reset: &str) {
    if map.files.is_empty() {
        return;
    }
    let (line, col) = map.line_col(span.file, span.lo);
    let text = map.line_text(span.file, line);
    let width = line.to_string().len();
    let _ = writeln!(out, "{:width$}{blue}-->{reset} {}:{line}:{col}", "", map.file(span.file).path);
    let _ = writeln!(out, "{:width$} {blue}|{reset}", "");
    let src = &map.file(span.file).text;
    let len = src
        .get(span.lo as usize..span.hi as usize)
        .map_or(1, |s| s.lines().next().unwrap_or("").chars().count())
        .max(1);
    let (text, before, len) = excerpt(text, col - 1, len);
    let _ = writeln!(out, "{blue}{line} |{reset} {text}");
    // Tabs are copied so that the caret lines up with the source line.
    let pad: String = text.chars().take(before).map(|c| if c == '\t' { '\t' } else { ' ' }).collect();
    let _ = writeln!(out, "{:width$} {blue}|{reset} {pad}{tint}{}{reset}", "", "^".repeat(len));
}

/// Lines of data can be very long; of those only the part around the error is shown.
const LONGEST_LINE: usize = 200;

/// The text to show for a line, and where `len` characters from column `at` (counted from 0) are in it.
fn excerpt(text: &str, at: usize, len: usize) -> (Cow<'_, str>, usize, usize) {
    const DOTS: &str = "...";
    if text.chars().nth(LONGEST_LINE).is_none() {
        return (Cow::Borrowed(text), at, len);
    }
    let from = at.saturating_sub(LONGEST_LINE / 4);
    let mut chars = text.chars().skip(from);
    let part: String = chars.by_ref().take(LONGEST_LINE).collect();
    let (front, back) = (if from > 0 { DOTS } else { "" }, if chars.next().is_some() { DOTS } else { "" });
    let len = len.min(LONGEST_LINE - (at - from));
    (Cow::Owned(format!("{front}{part}{back}")), at - from + front.len(), len)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_lines_are_cut_around_the_error() {
        let line = format!("{}xy{}", "a".repeat(5000), "b".repeat(5000));
        let (text, at, len) = excerpt(&line, 5000, 2);
        assert!(text.len() < 220 && text.starts_with("...a") && text.ends_with("b..."));
        assert_eq!((&text[at..at + len], len), ("xy", 2));
        assert_eq!(excerpt(&line, 0, 9000).2, LONGEST_LINE);
        assert!(excerpt(&line, 0, 1).0.starts_with("aaa"));
        assert!(excerpt(&line, 10001, 1).0.ends_with("bbb"));
        assert_eq!(excerpt("short", 1, 2), (Cow::Borrowed("short"), 1, 2));
    }
}
