//! Recursive descent parser.
//!
//! Layout is handled here, not in the lexer: a block is either `:` and deeper indented lines or
//! `{ ... }`, whatever stands around it. A syntax error ends the current statement only; parsing
//! goes on with the next one, so several errors are found in one run.

mod decl;
mod expr;
mod hints;
mod stmt;
mod types;
#[cfg(test)]
mod tests;

use crate::ast::*;
use crate::diag::Diag;
use crate::dialect::{self, Dialect, Words};
use crate::lexer::{self, match_brackets, Lexed, NO_PAIR};
use crate::name::Name;
use crate::source::{FileId, SourceMap, Span};
use crate::token::{Comment, Kw, Op, Tok, Token};
use crate::map::{HashMap, HashSet};
use std::rc::Rc;

#[derive(Clone, Debug, Default)]
pub struct ParseOptions {
    /// Extra dialect (`es`, `Deutsch`, ...) for files without a `#lang` line.
    pub dialect: Option<String>,
    /// `**kwargs` behind `*args` of a function inside another one is a parameter. Else such a function takes no names:
    /// function values get their arguments by position.
    pub keep_names: bool,
}

/// Parses a file of `map`. The module is complete when no diagnostic is an error.
pub fn parse_module(map: &SourceMap, file: FileId, opts: &ParseOptions) -> (Module, Vec<Diag>) {
    parse_read(map, file, opts, None)
}

/// The same for who has asked for the [language](SourceMap::language) of the file before, which gives `read`.
pub fn parse_read(map: &SourceMap, file: FileId, opts: &ParseOptions, read: Option<Lexed>) -> (Module, Vec<Diag>) {
    let parsed = parse_tokens(&map.file(file).text, file, opts, Wanted::Tree, read);
    (parsed.module, parsed.diags)
}

/// Adds `text` to `map` as a file called `name` and parses it.
pub fn parse_snippet(map: &mut SourceMap, name: &str, text: &str) -> (Module, Vec<Diag>) {
    let file = map.add(name, text);
    parse_module(map, file, &ParseOptions::default())
}

/// Parses the expression in the byte range `lo..hi` of a file, with spans that point into the file.
pub fn parse_expr_str(
    map: &SourceMap,
    file: FileId,
    lo: usize,
    hi: usize,
    opts: &ParseOptions,
) -> (Option<Expr>, Vec<Diag>) {
    let src = &map.file(file).text;
    let (words, mut diags) = words_for(src, file, opts);
    let hi = hi.min(src.len());
    if lo > hi || !src.is_char_boundary(lo) || !src.is_char_boundary(hi) {
        return (None, diags);
    }
    let lexed = lexer::lex_range(src, file, &words, lo, hi);
    diags.extend(lexed.diags);
    let mut p = Parser::new(src, file, &words, lexed.tokens, diags, Wanted::Tree);
    p.nl = false;
    let expr = p.whole_expr();
    let mut diags = p.diags;
    tidy(&mut diags);
    (expr.ok(), diags)
}

/// What a word in the source turned out to be; used to translate files.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum UseKind {
    Kw(Kw),
    /// `bukan` between two operands, short for `adalah bukan`.
    IsNot,
    /// Expression or type name, looked up in the scope that starts at the given token.
    Name(usize),
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Use {
    pub lo: u32,
    pub hi: u32,
    pub kind: UseKind,
}

/// What the parser has to note besides the tree.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Wanted {
    Tree,
    /// The layout, for the formatter.
    Layout,
    /// Every use and binding of a name, to translate the file.
    Names,
}

/// Facts about tokens that the formatter needs, indexed like the tokens. Empty if nobody wants them.
#[derive(Clone, Debug, Default)]
pub(crate) struct Layout {
    pub marks: Vec<u16>,
    /// For the first token of a statement or clause: the opener of the surrounding block.
    pub parent: Vec<u32>,
    /// For `:` and `{` that open a block: the token whose line the block is indented against. For
    /// `else` and other clauses: the first token of their statement.
    pub anchor: Vec<u32>,
}

impl Layout {
    /// For `n` tokens.
    fn new(n: usize) -> Layout {
        Layout { marks: vec![0; n], parent: vec![NONE; n], anchor: vec![NONE; n] }
    }
}

pub(crate) mod mark {
    /// Prefix operator.
    pub const UNARY: u16 = 1;
    /// Belongs directly to the token before it: call parentheses, index brackets, postfix `!`.
    pub const POSTFIX: u16 = 2;
    /// `=` without spaces: named argument or default value without type.
    pub const TIGHT: u16 = 4;
    pub const BLOCK_OPEN: u16 = 8;
    pub const BLOCK_CLOSE: u16 = 16;
    /// `:` in a slice.
    pub const SLICE: u16 = 32;
}

/// Statement that belongs to no block.
pub(crate) const TOP: u32 = u32::MAX - 1;
pub(crate) const NONE: u32 = u32::MAX;
/// Scope of the module itself; functions are identified by their `def` token.
pub(crate) const MODULE_SCOPE: usize = usize::MAX;

pub(crate) struct Parsed {
    pub module: Module,
    pub diags: Vec<Diag>,
    pub tokens: Vec<Token>,
    pub comments: Vec<Comment>,
    pub layout: Layout,
    pub uses: Vec<Use>,
    pub binds: HashSet<(usize, Name)>,
    pub scopes: HashMap<usize, usize>,
}

impl Parsed {
    pub fn has_errors(&self) -> bool {
        self.diags.iter().any(Diag::is_error)
    }

    /// True if `name` is defined in the file itself, as seen from `scope`.
    pub fn is_bound(&self, mut scope: usize, name: &str) -> bool {
        loop {
            if self.binds.contains(&(scope, name.into())) {
                return true;
            }
            if scope == MODULE_SCOPE {
                return false;
            }
            scope = self.scopes.get(&scope).copied().unwrap_or(MODULE_SCOPE);
        }
    }
}

/// The name of the language that a file is written in and the place where it stands, if the file says it or the options do.
fn language<'s>(src: &'s str, opts: &'s ParseOptions) -> Option<(usize, usize, &'s str)> {
    lexer::directive(src).or_else(|| Some((0, 0, opts.dialect.as_deref()?)))
}

/// The language of a file, if it is not written with the words of English and Indonesian.
pub fn dialect_of(src: &str, opts: &ParseOptions) -> Option<&'static Dialect> {
    language(src, opts).and_then(|(_, _, name)| dialect::find(name))
}

/// Finds out which words are keywords in a file.
fn words_for(src: &str, file: FileId, opts: &ParseOptions) -> (Words, Vec<Diag>) {
    let chosen = dialect_of(src, opts);
    let unknown = language(src, opts).filter(|_| chosen.is_none()).map(|(lo, hi, name)| {
        let codes = dialect::codes();
        Diag::error(Span::new(file, lo, hi), format!("there is no dialect `{name}`"), format!("tidak ada dialek `{name}`"))
            .help(format!("available: {codes}"), format!("yang tersedia: {codes}"))
    });
    (Words::new(chosen), unknown.into_iter().collect())
}

pub(crate) fn parse_source(src: &str, file: FileId, opts: &ParseOptions, wanted: Wanted) -> Parsed {
    parse_tokens(src, file, opts, wanted, None)
}

/// `read`: what the lexer makes of the file with the words of English and Indonesian, if that is known.
fn parse_tokens(src: &str, file: FileId, opts: &ParseOptions, wanted: Wanted, read: Option<Lexed>) -> Parsed {
    let (words, early) = words_for(src, file, opts);
    let lex = || lexer::lex(src, file, &words);
    let run = |lexed: Lexed, hidden: HashSet<(usize, Name)>| {
        let mut diags = early.clone();
        diags.extend(lexed.diags);
        let mut p = Parser::new(src, file, &words, lexed.tokens, diags, wanted);
        p.keep_names = opts.keep_names;
        p.hidden = hidden;
        let body = p.module();
        (body, p, lexed.comments)
    };
    let (mut body, mut p, mut comments) = run(read.filter(|_| words.usual).unwrap_or_else(lex), HashSet::default());
    // A localized library name that the file defines itself is an ordinary name. Definitions may
    // follow their use, so the second pass starts with the knowledge of the first one.
    let hidden: HashSet<_> = p.binds.iter().filter(|(_, n)| words.library(n).is_some()).cloned().collect();
    if !hidden.is_empty() {
        (body, p, comments) = run(lex(), hidden);
    }
    let Parser { mut diags, toks, layout, uses, binds, scopes, piped, .. } = p;
    tidy(&mut diags);
    Parsed {
        module: Module { file, body, piped },
        diags,
        tokens: toks,
        comments,
        layout,
        uses,
        binds,
        scopes,
    }
}

/// Source order, one message per place, and not hundreds of them.
fn tidy(diags: &mut Vec<Diag>) {
    diags.sort_by_key(|d| d.span.lo);
    diags.dedup_by(|b, a| a.span == b.span && (a.msg == b.msg || (a.is_error() && b.is_error())));
    const MAX: usize = 100;
    if diags.iter().filter(|d| d.is_error()).count() > MAX {
        let mut n = 0;
        diags.retain(|d| {
            n += d.is_error() as usize;
            n <= MAX
        });
    }
}

/// The error has been added to the diagnostics already.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Reported;
pub(crate) type P<T> = Result<T, Reported>;

/// Kind of the innermost block.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Ctx {
    /// Statements start in this column.
    Indent(u32),
    Brace,
    /// Simple statements after `:` on the same line.
    Inline,
}

/// Nesting of brackets, blocks and prefix operators. Keeps the recursion of the parser and of later
/// phases within a normal thread stack.
const MAX_DEPTH: u32 = 192;
/// Operators in one chain such as `a + b + c`; they nest to the left in the tree.
const MAX_CHAIN: usize = 500;

/// Where a statement stands; restored after an error inside of it.
#[derive(Clone, Copy)]
struct Place {
    ctx: usize,
    scopes: usize,
    depth: u32,
    opener: u32,
    in_method: bool,
    in_func: bool,
    in_lambda: bool,
    in_async: bool,
    in_loop: bool,
    in_handler: bool,
}

pub(crate) struct Parser<'a> {
    src: &'a str,
    file: FileId,
    words: &'a Words,
    toks: Vec<Token>,
    /// Index of the matching closer for every opening bracket.
    pairs: Vec<u32>,
    pos: usize,
    /// Newlines end statements here (false inside brackets).
    nl: bool,
    /// First token of the statement or class member being read.
    item_start: usize,
    ctx: Vec<Ctx>,
    depth: u32,
    diags: Vec<Diag>,
    opener: u32,
    in_method: bool,
    /// `self`
    own_name: Name,
    in_func: bool,
    /// The innermost function is a lambda.
    in_lambda: bool,
    /// The innermost function is an `async def`.
    in_async: bool,
    /// The function whose header is read stands inside another function.
    nested: bool,
    /// Names of the `**kwargs` parameters that are visible.
    kwargs: Vec<Ident>,
    keep_names: bool,
    /// Inside `__getattr__`, whose functions are called where the names are known.
    in_getattr: bool,
    in_loop: bool,
    in_handler: bool,
    /// Number of `with` statements so far: the names of their variables stay the same in a translation.
    withs: usize,
    /// Position behind the `}` of the statement block that was closed last.
    brace_end: usize,
    /// Token that ended the last indented block, and the column of that block.
    dedent: (usize, u32),
    /// Column to which the lines return after one that did not line up; that is no second mistake.
    resumed: Option<u32>,
    /// Classes from the body of the class that was read last; they stand in front of it.
    inner: Vec<Stmt>,
    /// Names of all functions defined in the file.
    defs: HashSet<Name>,
    /// See [`Module::piped`].
    piped: Vec<Span>,
    /// What a pipe gives looks like a variable or an element there, as in `x |> _[0]`, but it is none.
    no_targets: Vec<Span>,
    /// Parameters of the functions around the current statement.
    params: Vec<Name>,
    layout: Layout,
    scope: Vec<usize>,
    scopes: HashMap<usize, usize>,
    binds: HashSet<(usize, Name)>,
    /// Localized library names that are ordinary names in a scope.
    hidden: HashSet<(usize, Name)>,
    track: bool,
    uses: Vec<Use>,
}

impl<'a> Parser<'a> {
    fn new(src: &'a str, file: FileId, words: &'a Words, mut toks: Vec<Token>, mut diags: Vec<Diag>, wanted: Wanted) -> Self {
        let pairs = match_brackets(&mut toks, file, &mut diags);
        func_names(&mut toks, &pairs);
        let defs = toks
            .windows(2)
            .filter(|w| w[0].hard_kw() == Some(Kw::Def))
            .filter_map(|w| w[1].word().cloned())
            .collect();
        let n = toks.len();
        Parser {
            src,
            file,
            words,
            toks,
            pairs,
            pos: 0,
            nl: true,
            item_start: 0,
            ctx: vec![],
            depth: 0,
            diags,
            opener: TOP,
            in_method: false,
            own_name: "self".into(),
            in_func: false,
            in_lambda: false,
            in_async: false,
            nested: false,
            kwargs: vec![],
            keep_names: false,
            in_getattr: false,
            in_loop: false,
            in_handler: false,
            withs: 0,
            brace_end: usize::MAX,
            dedent: (usize::MAX, 0),
            resumed: None,
            defs,
            piped: vec![],
            no_targets: vec![],
            inner: vec![],
            params: vec![],
            layout: Layout::new(if wanted == Wanted::Layout { n } else { 0 }),
            scope: vec![MODULE_SCOPE],
            scopes: HashMap::default(),
            binds: HashSet::default(),
            hidden: HashSet::default(),
            track: wanted == Wanted::Names,
            uses: vec![],
        }
    }

    // ------------------------------------------------------------- tokens

    fn tok(&self) -> &Token {
        &self.toks[self.pos]
    }
    /// Token `n` places ahead; the last one is `Eof` and repeats forever.
    fn ahead(&self, n: usize) -> &Token {
        &self.toks[(self.pos + n).min(self.toks.len() - 1)]
    }
    /// Moves to the next token and returns the index of the one that was passed.
    fn bump(&mut self) -> usize {
        let i = self.pos;
        if i + 1 < self.toks.len() {
            self.pos += 1;
        }
        i
    }
    fn at(&self, op: Op) -> bool {
        self.tok().is(op)
    }
    fn at_kw(&self, kw: Kw) -> bool {
        self.tok().kw() == Some(kw)
    }
    /// A significant line break separates the current token from the statement being read.
    fn broke(&self) -> bool {
        self.nl && self.tok().first && self.pos != self.item_start
    }
    /// The operator stands here, on the same logical line.
    fn here(&self, op: Op) -> bool {
        self.at(op) && !self.broke()
    }
    fn here_kw(&self, kw: Kw) -> bool {
        self.at_kw(kw) && !self.broke()
    }
    fn eat(&mut self, op: Op) -> bool {
        let yes = self.here(op);
        if yes {
            self.bump();
        }
        yes
    }
    /// `,` outside brackets that another name must follow; the name may stand on the next line.
    fn eat_comma(&mut self) -> bool {
        let yes = self.eat(Op::Comma);
        if yes && !self.list_ends() {
            self.item_start = self.pos;
        }
        yes
    }
    /// Nothing more belongs to the current statement.
    fn at_end(&self) -> bool {
        let t = self.tok();
        t.is_eof() || self.broke() || t.is(Op::Semi) || t.is(Op::RBrace)
    }
    /// Moves over a keyword and remembers that it was used as one.
    fn bump_kw(&mut self) -> usize {
        let i = self.bump();
        if self.track {
            let t = &self.toks[i];
            if let Some(kw) = t.kw() {
                self.uses.push(Use { lo: t.lo, hi: t.hi, kind: UseKind::Kw(kw) });
            }
        }
        i
    }
    /// Index of the bracket that closes the opener at `i`.
    fn pair(&self, i: usize) -> Option<usize> {
        self.pairs.get(i).filter(|&&p| p != NO_PAIR).map(|&p| p as usize)
    }

    fn mark(&mut self, i: usize, flag: u16) {
        if let Some(m) = self.layout.marks.get_mut(i) {
            *m |= flag;
        }
    }
    /// The statement or clause that begins with token `i` stands in the current block.
    fn set_parent(&mut self, i: usize) {
        if let Some(p) = self.layout.parent.get_mut(i) {
            *p = self.opener;
        }
    }
    fn set_anchor(&mut self, i: usize, anchor: usize) {
        if let Some(a) = self.layout.anchor.get_mut(i) {
            *a = anchor as u32;
        }
    }

    // -------------------------------------------------------------- spans

    fn span_of(&self, i: usize) -> Span {
        let t = &self.toks[i];
        Span { file: self.file, lo: t.lo, hi: t.hi }
    }
    fn span(&self) -> Span {
        self.span_of(self.pos)
    }
    /// End of the previous token: the place where something is missing.
    fn after_prev(&self) -> Span {
        let at = if self.pos == 0 { self.tok().lo } else { self.toks[self.pos - 1].hi };
        Span { file: self.file, lo: at, hi: at }
    }
    /// From token `start` to the last token that was read.
    fn span_from(&self, start: usize) -> Span {
        let last = self.pos.saturating_sub(1).max(start);
        self.span_of(start).to(self.span_of(last))
    }

    // ------------------------------------------------------------- errors

    fn error(&mut self, span: Span, en: impl Into<String>, id: impl Into<String>) -> &mut Diag {
        self.diags.push(Diag::error(span, en, id));
        self.diags.last_mut().expect("just pushed")
    }
    fn fail<T>(&mut self, span: Span, en: impl Into<String>, id: impl Into<String>) -> P<T> {
        self.error(span, en, id);
        Err(Reported)
    }
    fn help(&mut self, en: impl Into<String>, id: impl Into<String>) {
        if let Some(d) = self.diags.last_mut() {
            d.help = Some(crate::diag::Msg::new(en, id));
        }
    }
    fn note(&mut self, span: Span, en: impl Into<String>, id: impl Into<String>) {
        if let Some(d) = self.diags.last_mut() {
            d.notes.push((span, crate::diag::Msg::new(en, id)));
        }
    }

    /// The current token in words, English and Indonesian.
    fn found(&self) -> (String, String) {
        if self.broke() {
            return ("the end of the line".into(), "akhir baris".into());
        }
        let t = self.tok();
        match &t.kind {
            Tok::Eof => ("the end of the file".into(), "akhir berkas".into()),
            Tok::Word { text, kw: Some(_), soft: false } => (format!("keyword `{text}`"), format!("kata kunci `{text}`")),
            Tok::Str(_) | Tok::FStr(_) | Tok::Bytes(_) => ("a string".into(), "string".into()),
            _ => {
                let text = self.src.get(t.lo as usize..t.hi as usize).unwrap_or("");
                (format!("`{text}`"), format!("`{text}`"))
            }
        }
    }

    /// "expected X, found Y" at the current token.
    fn expected<T>(&mut self, en: &str, id: &str) -> P<T> {
        if self.tok().kind == Tok::Bad {
            return Err(Reported); // the lexer explained it
        }
        let (fe, fi) = self.found();
        let span = if self.tok().is_eof() || self.broke() { self.after_prev() } else { self.span() };
        self.fail(span, format!("expected {en}, found {fe}"), format!("seharusnya {id}, bukan {fi}"))
    }

    fn expect(&mut self, op: Op) -> P<usize> {
        if self.here(op) {
            return Ok(self.bump());
        }
        let text = format!("`{}`", op.text());
        self.expected(&text, &text)
    }

    fn enter(&mut self) -> P<()> {
        if self.depth >= MAX_DEPTH {
            return self.fail(
                self.span(),
                "the code is nested too deeply here",
                "kode di sini bersarang terlalu dalam",
            );
        }
        self.depth += 1;
        Ok(())
    }
    fn leave(&mut self) {
        self.depth -= 1;
    }

    /// Goes inside a bracket: newlines stop mattering. Returns the opener, or fails silently when the
    /// bracket is never closed, because that has been reported.
    fn open(&mut self) -> P<(usize, bool)> {
        let o = self.pos;
        if self.pair(o).is_none() {
            return Err(Reported);
        }
        self.enter()?;
        self.bump();
        Ok((o, std::mem::replace(&mut self.nl, false)))
    }

    /// Expects the closer of the bracket opened by `open`.
    fn close(&mut self, (o, nl): (usize, bool), en: &str, id: &str) -> P<()> {
        if self.pair(o) != Some(self.pos) {
            let close = match self.toks[o].op() {
                Some(Op::LParen) => ")",
                Some(Op::LBracket) => "]",
                _ => "}",
            };
            return self.expected(&format!("{en}`{close}`"), &format!("{id}`{close}`"));
        }
        self.bump();
        self.nl = nl;
        self.leave();
        Ok(())
    }

    /// In a comma separated list inside a bracket: moves over the comma. False at the closer.
    fn more(&mut self, o: usize) -> bool {
        self.at(Op::Comma) && {
            self.bump();
            self.pair(o) != Some(self.pos)
        }
    }

    // -------------------------------------------------------------- names

    fn is_hidden(&self, name: &str) -> bool {
        !self.hidden.is_empty() && self.scope.iter().any(|&s| self.hidden.contains(&(s, name.into())))
    }

    /// Canonical spelling of a localized library name.
    fn canonical(&self, name: &Name) -> Name {
        match self.words.library(name) {
            Some(c) if !self.is_hidden(name) => c.clone(),
            _ => name.clone(),
        }
    }

    fn use_name(&mut self, i: usize) {
        if self.track {
            let t = &self.toks[i];
            let scope = *self.scope.last().unwrap_or(&MODULE_SCOPE);
            self.uses.push(Use { lo: t.lo, hi: t.hi, kind: UseKind::Name(scope) });
        }
    }

    /// Remembers that the current scope defines `name`.
    fn bind(&mut self, name: &Name) {
        if self.track || self.words.library(name).is_some() {
            let scope = *self.scope.last().unwrap_or(&MODULE_SCOPE);
            self.binds.insert((scope, name.clone()));
        }
    }

    /// `bind` for an expression that turned out to be an assignment target.
    fn bind_target(&mut self, e: &Expr) {
        match &e.kind {
            ExprKind::Name(_) => {
                let text = self.src.get(e.span.lo as usize..e.span.hi as usize).unwrap_or("");
                let name = text.trim_matches(|c: char| c == '(' || c == ')' || c.is_whitespace());
                if self.track || self.words.library(name).is_some() {
                    self.bind(&name.into());
                }
            }
            ExprKind::Tuple(items) | ExprKind::List(items) => {
                for i in items {
                    self.bind_target(i);
                }
            }
            ExprKind::Star(e) => self.bind_target(e),
            _ => {}
        }
    }

    /// Reads the name of something that is being defined.
    fn decl_name(&mut self, en: &str, id: &str) -> P<Ident> {
        let ident = self.plain_name(en, id)?;
        self.bind(&ident.name);
        Ok(ident)
    }

    /// Reads a name that is not looked up in a scope (field, named argument, ...).
    fn plain_name(&mut self, en: &str, id: &str) -> P<Ident> {
        if !self.broke() {
            if let Some(name) = self.tok().name().cloned() {
                let span = self.span();
                self.bump();
                return Ok(Ident { name, span });
            }
            if let Some(kw) = self.tok().word().cloned() {
                self.error(
                    self.span(),
                    format!("`{kw}` is a keyword and cannot be the name of {en}"),
                    format!("`{kw}` adalah kata kunci dan tidak bisa menjadi nama {id}"),
                );
                self.help(format!("choose another name, for example `{kw}_`"), format!("pilih nama lain, misalnya `{kw}_`"));
                // Go on as if the name were fine: the rest can still be checked.
                let span = self.span();
                self.bump();
                return Ok(Ident { name: kw, span });
            }
        }
        self.expected(&format!("the name of {en}"), &format!("nama {id}"))
    }

    // ------------------------------------------------------------- blocks

    fn place(&self) -> Place {
        Place {
            ctx: self.ctx.len(),
            scopes: self.scope.len(),
            depth: self.depth,
            opener: self.opener,
            in_method: self.in_method,
            in_func: self.in_func,
            in_lambda: self.in_lambda,
            in_async: self.in_async,
            in_loop: self.in_loop,
            in_handler: self.in_handler,
        }
    }

    fn restore(&mut self, p: Place) {
        self.ctx.truncate(p.ctx);
        self.scope.truncate(p.scopes);
        self.depth = p.depth;
        self.opener = p.opener;
        self.in_method = p.in_method;
        self.in_func = p.in_func;
        self.in_lambda = p.in_lambda;
        self.in_async = p.in_async;
        self.in_loop = p.in_loop;
        self.in_handler = p.in_handler;
        self.nl = true;
    }

    fn module(&mut self) -> Block {
        let mut body = vec![];
        while !self.tok().is_eof() {
            self.items(Ctx::Indent(0), false, &mut |p| p.stmt(&mut body));
            if !self.tok().is_eof() {
                // A closer whose opener was skipped after an error.
                if !self.diags.iter().any(Diag::is_error) {
                    let _ = self.expected::<()>("a statement", "pernyataan");
                }
                self.bump();
            }
        }
        body
    }

    /// Parses the items of one block until its end. `commas` allows `,` between items.
    fn items(&mut self, ctx: Ctx, commas: bool, item: &mut dyn FnMut(&mut Self) -> P<()>) {
        self.ctx.push(ctx);
        let place = self.place();
        self.nl = true;
        let mut recovered = false;
        let mut started = false;
        loop {
            while self.at(Op::Semi) || (commas && self.at(Op::Comma)) {
                let t = self.tok();
                if t.first {
                    // `;` at the start of a line belongs to the block of its column.
                    let outside = match ctx {
                        Ctx::Inline => started,
                        Ctx::Indent(c) => t.col < c,
                        Ctx::Brace => false,
                    };
                    if outside {
                        break;
                    }
                    if t.is(Op::Semi) {
                        self.set_parent(self.pos);
                    }
                }
                self.bump();
            }
            let t = self.tok();
            if t.is_eof() || t.op().is_some_and(Op::is_closer) {
                break;
            }
            if t.first {
                match ctx {
                    Ctx::Inline if started => break,
                    Ctx::Indent(c) if t.col < c => {
                        self.dedent = (self.pos, c);
                        break;
                    }
                    Ctx::Indent(c) if t.col > c => {
                        let col = t.col;
                        if !recovered && self.resumed != Some(col) {
                            self.bad_indent(c);
                            self.resumed = (self.dedent.0 == self.pos).then_some(self.dedent.1);
                        }
                        if self.depth >= MAX_DEPTH {
                            self.pos = self.toks.len() - 1;
                            break;
                        }
                        self.depth += 1;
                        self.items(Ctx::Indent(col), commas, item);
                        self.depth -= 1;
                        self.resumed = None;
                        recovered = false;
                        continue;
                    }
                    _ => {}
                }
            }
            started = true;
            let s = self.pos;
            self.item_start = s;
            self.set_parent(s);
            let mut result = item(self);
            if result.is_ok() {
                result = match self.end_item(s, commas) {
                    Ok(true) => {
                        // A misspelt keyword was replaced: read the statement again.
                        self.pos = s;
                        self.item_start = s;
                        self.restore(place);
                        item(self).and_then(|_| self.end_item(s, commas).map(|_| ()))
                    }
                    r => r.map(|_| ()),
                };
            }
            recovered = result.is_err();
            if recovered {
                self.restore(place);
                self.sync(s);
            }
            if self.pos == s && !self.tok().is_eof() {
                self.bump();
            }
        }
        self.ctx.pop();
    }

    fn bad_indent(&mut self, c: u32) {
        let span = self.span();
        let tabs = self.src.contains('\t');
        let (_, inner) = self.dedent;
        if self.dedent.0 == self.pos {
            self.error(
                span,
                "this line does not line up with any open block",
                "baris ini tidak sejajar dengan blok mana pun",
            );
            let col = self.tok().col;
            self.help(
                format!("it starts in column {}; the blocks around it start in columns {} and {}", col + 1, c + 1, inner + 1),
                format!("baris ini mulai di kolom {}; blok di sekitarnya mulai di kolom {} dan {}", col + 1, c + 1, inner + 1),
            );
        } else {
            self.error(span, "unexpected indentation", "indentasi tidak diharapkan");
            let op = self.tok().op().is_some_and(|o| !o.is_opener()) || self.tok().hard_kw().is_some_and(|k| matches!(k, Kw::And | Kw::Or));
            if op {
                self.help(
                    "to continue an expression on the next line, end the line with the operator or put the expression in parentheses",
                    "untuk menyambung ekspresi ke baris berikutnya, akhiri baris dengan operatornya atau pakai tanda kurung",
                );
            } else {
                self.help(
                    "statements of one block start in the same column; only `:` or `{` begins a deeper one",
                    "pernyataan dalam satu blok mulai di kolom yang sama; hanya `:` atau `{` yang memulai blok lebih dalam",
                );
            }
        }
        if tabs {
            self.note(
                span,
                "the file contains tabs, which count as moving to the next multiple of 4 columns",
                "berkas ini memakai tab, yang dihitung maju ke kelipatan 4 kolom berikutnya",
            );
        }
    }

    /// Skips the rest of the statement that started at token `s`.
    fn sync(&mut self, s: usize) {
        let mut i = s;
        loop {
            let t = &self.toks[i];
            if t.is_eof() {
                break;
            }
            if i > s && i >= self.pos && (t.first || t.is(Op::Semi) || t.is(Op::RBrace)) {
                break;
            }
            i = match self.pair(i) {
                Some(close) if t.op().is_some_and(Op::is_opener) => close + 1,
                _ => i + 1,
            };
        }
        self.pos = i.min(self.toks.len() - 1);
    }

    /// After an error in the header of a block: moves to the `:` or `{` that starts the block, if it
    /// is on the same line. `from` is the first token of the header.
    fn skip_header(&mut self, from: usize) {
        self.nl = true;
        let mut i = self.pos.max(from + 1);
        while i < self.toks.len() {
            let t = &self.toks[i];
            if t.is_eof() || (t.first && i > from) {
                return;
            }
            if t.is(Op::LBrace) || (t.is(Op::Colon) && self.toks[i + 1].first) {
                self.pos = i;
                return;
            }
            i = match self.pair(i) {
                Some(close) if t.op().is_some_and(Op::is_opener) => close + 1,
                _ => i + 1,
            };
        }
    }

    /// Statements of the block that belongs to the header starting at token `at`.
    fn block(&mut self, at: usize) -> P<Block> {
        let mut body = vec![];
        self.block_of(at, false, &mut |p| p.stmt(&mut body))?;
        Ok(body)
    }

    /// `{` at token `o`, directly behind a `:`, is meant to open a block: nothing uses its value.
    fn block_brace(&self, o: usize) -> bool {
        let Some(close) = self.pair(o) else { return true };
        let after = &self.toks[close + 1];
        after.first || after.is_eof() || after.is(Op::Semi) || after.is(Op::RBrace) || after.hard_kw().is_some_and(Kw::starts_statement)
    }

    /// Reads `: ...` or `{ ... }` and calls `item` for every item in it. Only fails when the code is
    /// nested too deeply; a missing block is reported and treated as empty.
    fn block_of(&mut self, at: usize, commas: bool, item: &mut dyn FnMut(&mut Self) -> P<()>) -> P<()> {
        self.enter()?;
        let place = (self.opener, self.nl);
        let indent = self.toks[at].indent;
        if self.here(Op::Colon) {
            let o = self.bump();
            self.begin_block(o, at);
            let t = self.tok();
            if t.is(Op::LBrace) && !t.first && self.block_brace(self.pos) {
                self.error(
                    self.span(),
                    "a block starts with `:` or with `{`, not with both",
                    "blok diawali `:` atau `{`, tidak keduanya",
                );
                self.help("remove the `:`", "hapus `:`");
                self.braces(at, commas, item);
            } else if t.is_eof() || t.first {
                // A `}` belongs to a block further out.
                if t.is_eof() || t.col <= indent || t.is(Op::RBrace) {
                    self.missing_block(at);
                } else {
                    let col = t.col;
                    self.items(Ctx::Indent(col), commas, item);
                }
            } else {
                self.items(Ctx::Inline, commas, item);
            }
        } else if self.at(Op::LBrace) {
            self.braces(at, commas, item);
        } else {
            self.missing_colon(at, commas, item);
        }
        (self.opener, self.nl) = place;
        self.leave();
        Ok(())
    }

    fn begin_block(&mut self, o: usize, at: usize) {
        self.mark(o, mark::BLOCK_OPEN);
        self.set_anchor(o, at);
        self.opener = o as u32;
    }

    fn braces(&mut self, at: usize, commas: bool, item: &mut dyn FnMut(&mut Self) -> P<()>) {
        let o = self.bump();
        self.begin_block(o, at);
        self.items(Ctx::Brace, commas, item);
        if self.at(Op::RBrace) {
            let c = self.bump();
            self.mark(c, mark::BLOCK_CLOSE);
            self.set_anchor(c, at);
            self.brace_end = self.pos;
        }
    }

    fn missing_block(&mut self, at: usize) {
        let head = self.word_text(at);
        let span = if self.tok().is_eof() { self.after_prev() } else { self.span() };
        self.error(span, "expected an indented block", "seharusnya ada blok yang menjorok ke dalam");
        self.note(
            self.span_of(at),
            format!("it belongs to this `{head}`"),
            format!("blok itu milik `{head}` ini"),
        );
        self.help(
            "indent the lines of the block, or write `pass` if it is meant to be empty",
            "jorokkan baris-baris bloknya, atau tulis `lewati` bila memang kosong",
        );
    }

    fn missing_colon(&mut self, at: usize, commas: bool, item: &mut dyn FnMut(&mut Self) -> P<()>) {
        let head = self.word_text(at);
        let indent = self.toks[at].indent;
        let t = self.tok();
        let at_line_end = t.is_eof() || t.first;
        if t.kind == Tok::Bad {
            // explained by the lexer
        } else if self.at_kw(Kw::Not) && !at_line_end {
            self.misplaced_not();
        } else if t.word().is_some_and(|w| matches!(&**w, "then" | "maka" | "do" | "lakukan" | "begin")) {
            let word = self.word_text(self.pos);
            self.error(self.span(), format!("`{word}` is not needed"), format!("`{word}` tidak diperlukan"));
            self.help("write `:` instead", "tulis `:` sebagai gantinya");
            self.bump();
        } else {
            let (fe, fi) = self.found();
            let (span, found_en, found_id) = if at_line_end {
                (self.after_prev(), String::new(), String::new())
            } else {
                (self.span(), format!(", found {fe}"), format!(", bukan {fi}"))
            };
            self.error(
                span,
                format!("expected `:` or `{{` after the `{head}` line{found_en}"),
                format!("seharusnya `:` atau `{{` setelah baris `{head}`{found_id}"),
            );
        }
        if self.tok().is_eof() {
            return;
        }
        if self.tok().first {
            // The block itself is probably there.
            if self.tok().col > indent {
                let col = self.tok().col;
                self.opener = TOP;
                self.items(Ctx::Indent(col), commas, item);
            }
            return;
        }
        self.skip_header(at);
        if self.here(Op::Colon) {
            self.bump();
            if self.tok().first && self.tok().col > indent {
                let col = self.tok().col;
                self.items(Ctx::Indent(col), commas, item);
            }
        } else if self.at(Op::LBrace) {
            self.braces(at, commas, item);
        } else {
            self.sync(self.pos);
        }
    }

    /// Text of token `i`, for messages.
    fn word_text(&self, i: usize) -> String {
        let t = &self.toks[i];
        self.src.get(t.lo as usize..t.hi as usize).unwrap_or("").to_string()
    }
}

/// Python programs call variables `func` and `function`. These words stand for `def` only in front
/// of the name of a function, and where JavaScript has a function without a name.
fn func_names(toks: &mut [Token], pairs: &[u32]) {
    for i in 0..toks.len().saturating_sub(1) {
        if toks[i].hard_kw() != Some(Kw::Def) {
            continue;
        }
        let Some(text) = toks[i].word().filter(|w| matches!(&***w, "func" | "function")).cloned() else { continue };
        let next = &toks[i + 1];
        let behind = i.checked_sub(1).map(|p| &toks[p]);
        let value = behind.is_some_and(|p| {
            p.kw() == Some(Kw::Return) || p.op().is_some_and(|o| matches!(o, Op::Eq | Op::LParen | Op::Comma | Op::Colon | Op::FatArrow))
        });
        let body = || pairs.get(i + 1).and_then(|c| toks.get(*c as usize + 1)).is_some_and(|t| t.is(Op::LBrace));
        // `jika func adalah kosong`: some operators can be names too.
        let named = next.name().is_some() && (next.kw().is_none() || toks[i].first);
        let keyword = !next.first && (named || (next.is(Op::LParen) && value && body()));
        if !keyword {
            toks[i].kind = Tok::Word { text, kw: None, soft: false };
        }
    }
}
