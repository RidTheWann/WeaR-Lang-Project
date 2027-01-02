//! Statements.

use super::decl::take_doc;
use super::expr::starts_operand;
use super::*;
use crate::scan;

/// Operator of a compound assignment.
pub(super) fn assign_op(op: Op) -> Option<BinOp> {
    Some(match op {
        Op::PlusEq => BinOp::Add,
        Op::MinusEq => BinOp::Sub,
        Op::StarEq => BinOp::Mul,
        Op::SlashEq => BinOp::Div,
        Op::SlashSlashEq => BinOp::FloorDiv,
        Op::PercentEq => BinOp::Mod,
        Op::StarStarEq => BinOp::Pow,
        Op::AmpEq => BinOp::BitAnd,
        Op::PipeEq => BinOp::BitOr,
        Op::CaretEq => BinOp::BitXor,
        Op::ShlEq => BinOp::Shl,
        Op::ShrEq => BinOp::Shr,
        _ => return None,
    })
}

/// Names people give to a caught error.
const NAMES_OF_ERRORS: [&str; 9] = ["e", "err", "ex", "exc", "error", "exception", "galat", "kesalahan", "salah"];

impl Parser<'_> {
    /// Parses one statement and appends it to `out`. A few forms produce several statements.
    pub(super) fn stmt(&mut self, out: &mut Block) -> P<()> {
        let s = self.pos;
        self.check_inline_compound();
        let kind = match self.statement_keyword() {
            Some(kw) => match self.keyword_stmt(kw, out)? {
                Some(kind) => kind,
                None => return Ok(()),
            },
            None => self.simple()?,
        };
        out.append(&mut self.inner);
        out.push(Stmt { kind, span: self.span_from(s) });
        Ok(())
    }

    /// `if a: if b: c` would leave open which `if` a following `else` belongs to.
    fn check_inline_compound(&mut self) {
        if self.ctx.last() != Some(&Ctx::Inline) || self.tok().first {
            return;
        }
        let compound = self.tok().hard_kw().is_some_and(|k| {
            matches!(k, Kw::If | Kw::While | Kw::For | Kw::Try | Kw::Def | Kw::Class)
        });
        if !compound {
            return;
        }
        // With braces everything is clear.
        let mut i = self.pos;
        while !self.toks[i].is_eof() && !(self.toks[i].first && i > self.pos) {
            let t = &self.toks[i];
            if t.is(Op::LBrace) {
                return;
            }
            if t.is(Op::Colon) {
                break;
            }
            i = match self.pair(i) {
                Some(c) if t.op().is_some_and(Op::is_opener) => c + 1,
                _ => i + 1,
            };
        }
        let word = self.word_text(self.pos);
        self.error(
            self.span(),
            format!("`{word}` cannot follow `:` on the same line"),
            format!("`{word}` tidak boleh mengikuti `:` pada baris yang sama"),
        );
        self.help("start a new, indented line", "mulai baris baru yang menjorok ke dalam");
    }

    /// The keyword that the current word stands for at the start of a statement. Soft keywords count
    /// only where the statement can actually continue that way.
    pub(super) fn statement_keyword(&self) -> Option<Kw> {
        let t = self.tok();
        let kw = t.kw()?;
        if t.hard_kw().is_some() {
            return Some(kw);
        }
        let next = self.ahead(1);
        let same_line = !next.first && !next.is_eof();
        let alone = !same_line || next.is(Op::Semi) || next.is(Op::RBrace);
        let word = same_line && next.name().is_some();
        let operand = same_line && starts_operand(next);
        let call = same_line && next.is(Op::LParen);
        // `name (` is a call when the file defines a function of that name.
        let defined = t.word().is_some_and(|w| self.defs.contains(w));
        let calls = call && (defined || t.word().is_some_and(|w| self.params.contains(w)));
        let fits = match kw {
            Kw::Match => {
                operand && (!next.op().is_some_and(|o| matches!(o, Op::LParen | Op::LBracket | Op::Minus | Op::Plus)) || self.block_follows(self.pos + 1))
            }
            Kw::Type => word,
            Kw::Extern | Kw::Export => same_line && next.word().is_some(),
            Kw::Extend | Kw::Struct | Kw::Enum | Kw::Global | Kw::Nonlocal => word,
            Kw::With => operand && !calls && self.block_follows(self.pos + 1),
            Kw::Async => [Kw::Def, Kw::For, Kw::With].iter().any(|k| self.at_async(*k)),
            Kw::Pass | Kw::Break | Kw::Continue => alone && !defined,
            Kw::Del | Kw::Assert => operand && !calls,
            Kw::Return => alone || (operand && !calls),
            // `yield[i] = x` assigns an element of a list with that name.
            Kw::Yield => {
                (alone && !defined)
                    || (same_line && next.kw() == Some(Kw::From))
                    || (operand && !(calls || (call && !self.in_func)) && !self.element_assigned(self.pos + 1))
            }
            Kw::Const | Kw::Var => word || (call && self.pair(self.pos + 1).is_some_and(|c| self.toks[c + 1].is(Op::Eq))),
            Kw::From => word && self.import_follows(self.pos + 1),
            Kw::Raise if alone => self.in_handler && !defined,
            Kw::Import | Kw::Raise | Kw::If | Kw::While | Kw::For | Kw::Def | Kw::Class => operand && !calls,
            Kw::Try => same_line && (next.is(Op::Colon) || next.is(Op::LBrace)),
            Kw::Test => self.is_test(self.pos),
            _ => false,
        };
        fits.then_some(kw)
    }

    /// The word `test` is at `i`, and behind it on the same line a text.
    pub(super) fn is_test(&self, i: usize) -> bool {
        let text = self.toks.get(i + 1).filter(|t| !t.first);
        self.toks[i].kw() == Some(Kw::Test) && text.is_some_and(|t| matches!(t.kind, Tok::Str(_) | Tok::FStr(_)))
    }

    /// The brackets at `i` are followed by an assignment operator.
    pub(super) fn element_assigned(&self, i: usize) -> bool {
        let close = self.toks[i].is(Op::LBracket).then(|| self.pair(i)).flatten();
        close.is_some_and(|c| self.toks[c + 1].op().is_some_and(|o| o == Op::Eq || assign_op(o).is_some()))
    }

    /// `a.b import`
    fn import_follows(&self, mut i: usize) -> bool {
        while !self.toks[i].first && (self.toks[i].word().is_some() || self.toks[i].is(Op::Dot)) {
            if self.toks[i].kw() == Some(Kw::Import) {
                return true;
            }
            i += 1;
        }
        false
    }

    /// The line contains `:` or `{` outside brackets, behind at least one token from `i` on. It goes on where the next one
    /// starts with `|>` or `.name`.
    fn block_follows(&self, i: usize) -> bool {
        let mut k = i;
        let ends = |k: usize| self.toks[k].first && k > i && !self.toks[k].is(Op::PipeTo) && !self.toks[k].is(Op::Dot);
        while !self.toks[k].is_eof() && !ends(k) {
            let t = &self.toks[k];
            if k > i && (t.is(Op::Colon) || t.is(Op::LBrace)) {
                return true;
            }
            k = match self.pair(k) {
                Some(c) if t.op().is_some_and(Op::is_opener) => c + 1,
                _ => k + 1,
            };
        }
        false
    }

    /// Returns None when the statements were appended to `out` directly.
    fn keyword_stmt(&mut self, kw: Kw, out: &mut Block) -> P<Option<StmtKind>> {
        let at = self.pos;
        let kind = match kw {
            Kw::If => self.if_stmt()?,
            Kw::While => self.while_stmt()?,
            Kw::For => self.for_stmt(false)?,
            Kw::Match => self.match_stmt()?,
            Kw::Try => self.try_stmt()?,
            Kw::Def => {
                let f = self.func(at, false, vec![], false)?;
                self.reject_self(&f);
                StmtKind::Func(Rc::new(f))
            }
            Kw::Export => {
                self.bump_kw();
                if !self.at_def() {
                    self.error(self.span(), "only functions can be exported", "hanya fungsi yang bisa diekspor");
                    self.help("write `export def name(...):`", "tulis `ekspor fungsi nama(...):`");
                    return Err(Reported);
                }
                let f = self.func(at, true, vec![], false)?;
                StmtKind::Func(Rc::new(f))
            }
            Kw::Async => {
                if self.at_async(Kw::Def) {
                    let f = self.func(at, false, vec![], false)?;
                    self.reject_self(&f);
                    return Ok(Some(StmtKind::Func(Rc::new(f))));
                }
                self.bump_kw();
                if !self.in_async {
                    let what = self.word_text(self.pos);
                    self.outside_async(self.span_of(at).to(self.span()), &format!("{} {what}", self.word_text(at)));
                }
                if self.at_kw(Kw::With) {
                    self.with_stmt(out, true)?;
                    return Ok(None);
                }
                self.for_stmt(true)?
            }
            Kw::Test => self.test()?,
            Kw::Class => StmtKind::Class(Rc::new(self.class(false, at, vec![])?)),
            Kw::Struct => StmtKind::Class(Rc::new(self.class(true, at, vec![])?)),
            Kw::Enum => StmtKind::Enum(Rc::new(self.enumeration()?)),
            Kw::Extend => StmtKind::Extend(Rc::new(self.extension()?)),
            Kw::Extern => StmtKind::Extern(Rc::new(self.external()?)),
            Kw::Type => self.type_alias()?,
            Kw::Var | Kw::Const => self.declaration(kw)?,
            Kw::Return => {
                self.bump_kw();
                if !self.in_func && self.resumed.is_none() {
                    self.error(self.span_of(at), "`return` outside a function", "`return` (`kembalikan`) di luar fungsi");
                }
                StmtKind::Return(if self.at_end() { None } else { Some(self.expr_list()?) })
            }
            Kw::Yield => {
                self.bump_kw();
                if !self.in_func && self.resumed.is_none() {
                    self.error(self.span_of(at), "`yield` outside a function", "`yield` (`hasilkan`) di luar fungsi");
                }
                // `hasilkan dari` alone sends out a variable called `dari`.
                let next = self.ahead(1);
                let source = !next.first && starts_operand(next) && !next.is(Op::Minus) && !next.is(Op::Plus);
                if self.here_kw(Kw::From) && (source || self.tok().hard_kw().is_some()) {
                    self.bump_kw();
                    StmtKind::YieldFrom(self.expr()?)
                } else {
                    StmtKind::Yield(if self.at_end() { None } else { Some(self.expr_list()?) })
                }
            }
            Kw::Break | Kw::Continue => {
                self.bump_kw();
                if !self.in_loop && self.resumed.is_none() {
                    let w = self.word_text(at);
                    self.error(self.span_of(at), format!("`{w}` outside a loop"), format!("`{w}` di luar perulangan"));
                }
                if kw == Kw::Break {
                    StmtKind::Break
                } else {
                    StmtKind::Continue
                }
            }
            Kw::Pass => {
                self.bump_kw();
                StmtKind::Pass
            }
            Kw::Raise => {
                self.bump_kw();
                if self.at_end() {
                    if !self.in_handler {
                        self.error(
                            self.span_of(at),
                            "`raise` without a value works only inside `except`",
                            "`raise` (`lempar`) tanpa nilai hanya berlaku di dalam `except` (`tangkap`)",
                        );
                    }
                    StmtKind::Raise(None, None)
                } else {
                    let e = self.expr()?;
                    let mut cause = None;
                    if self.here_kw(Kw::From) {
                        self.bump_kw();
                        cause = Some(self.expr()?);
                    }
                    StmtKind::Raise(Some(e), cause)
                }
            }
            Kw::Assert => {
                self.bump_kw();
                let cond = self.expr()?;
                let msg = if self.eat(Op::Comma) { Some(self.expr()?) } else { None };
                StmtKind::Assert { cond, msg }
            }
            Kw::Del => {
                self.bump_kw();
                let list = self.expr_list()?;
                let targets = match list.kind {
                    ExprKind::Tuple(items) => items,
                    _ => vec![list],
                };
                for t in targets {
                    self.no_pipe(&t)?;
                    if !matches!(t.kind, ExprKind::Index { .. } | ExprKind::Slice { .. } | ExprKind::Name(_)) {
                        self.error(t.span, "only `d[key]`, `xs[index]` or a variable can be deleted", "hanya `d[kunci]`, `xs[indeks]`, atau variabel yang bisa dihapus");
                        self.help(
                            "every object of a class has the same fields: give it another value, for example `none`",
                            "semua objek sebuah kelas punya atribut yang sama: beri nilai lain, misalnya `kosong`",
                        );
                        continue;
                    }
                    let span = t.span;
                    out.push(Stmt { kind: StmtKind::Del(t), span });
                }
                return Ok(None);
            }
            Kw::Global => {
                self.bump_kw();
                let mut names = vec![self.plain_name("a global variable", "variabel global")?];
                while self.eat_comma() {
                    names.push(self.plain_name("a global variable", "variabel global")?);
                }
                StmtKind::Global(names)
            }
            Kw::Nonlocal => {
                self.bump_kw();
                let mut names = vec![];
                loop {
                    names.push(self.plain_name("a variable of the surrounding function", "variabel fungsi di sekitarnya")?);
                    if !self.eat_comma() {
                        break;
                    }
                }
                StmtKind::Nonlocal(names)
            }
            Kw::With => {
                self.with_stmt(out, false)?;
                return Ok(None);
            }
            Kw::Import => {
                self.import(out)?;
                return Ok(None);
            }
            Kw::From => {
                let import = self.from_import()?;
                // `from __future__ import annotations`: everything it can switch on is on already.
                if matches!(&import, Import::From { path, .. } if &*path[0].name == "__future__") {
                    return Ok(Some(StmtKind::Pass));
                }
                StmtKind::Import(import)
            }
            Kw::Elif | Kw::Else | Kw::Except | Kw::Finally | Kw::Case => return self.stray_clause(kw),
            _ => self.simple()?,
        };
        Ok(Some(kind))
    }

    fn reject_self(&mut self, f: &FuncDef) {
        // A decorator for methods has it: `def wrapper(self, *args):` inside a function.
        let wrapper = self.in_func && !self.in_method;
        if let Some(p) = f.params.first().filter(|p| &*p.name.name == "self" && !self.in_method && !wrapper) {
            self.error(p.name.span, "only methods have a `self` parameter", "hanya metode yang punya parameter `self` (`diri`)");
            self.help("indent the function so that it belongs to the class", "jorokkan fungsi ini supaya menjadi bagian dari kelasnya");
        }
    }

    // ------------------------------------------------------------ clauses

    /// True if the current token is the clause `kw` of the statement that is being parsed (`else` of
    /// this `if`, ...). `start` is the first token of the statement.
    fn clause(&mut self, kw: Kw, start: usize) -> bool {
        if !self.at_kw(kw) && !self.clause_typo(kw) {
            return false;
        }
        let t = self.tok();
        if t.hard_kw().is_none() {
            // `jikalau = 3` after an `if` is an ordinary statement.
            let next = self.ahead(1);
            if next.first || !(starts_operand(next) || next.is(Op::Colon) || next.is(Op::LBrace)) {
                return false;
            }
        }
        let (first, col) = (t.first, t.col);
        if first {
            match self.ctx.last() {
                Some(Ctx::Inline) => return false,
                Some(&Ctx::Indent(c)) if col < c => return false,
                Some(&Ctx::Indent(c)) if col > c => {
                    let (word, head) = (self.word_text(self.pos), self.word_text(start));
                    self.error(
                        self.span(),
                        format!("this `{word}` does not line up with its `{head}`"),
                        format!("`{word}` ini tidak sejajar dengan `{head}`-nya"),
                    );
                    self.note(self.span_of(start), format!("the `{head}` starts here"), format!("`{head}` dimulai di sini"));
                }
                _ => {}
            }
        } else if self.brace_end != self.pos {
            self.clause_on_same_line();
        }
        self.set_parent(self.pos);
        self.set_anchor(self.pos, start);
        true
    }

    /// `else` that belongs to nothing.
    fn stray_clause(&mut self, kw: Kw) -> P<Option<StmtKind>> {
        let at = self.pos;
        let word = self.word_text(at);
        let owner = match kw {
            Kw::Case => "match",
            Kw::Except | Kw::Finally => "try",
            _ => "if",
        };
        self.error(
            self.span(),
            format!("`{word}` without a matching `{owner}`"),
            format!("`{word}` tanpa `{owner}` yang cocok"),
        );
        if matches!(self.ctx.last(), Some(Ctx::Indent(_))) && kw != Kw::Case {
            self.help(
                format!("`{word}` must start in the same column as its `{owner}`, directly after its block"),
                format!("`{word}` harus mulai di kolom yang sama dengan `{owner}`-nya, tepat setelah bloknya"),
            );
        }
        self.bump();
        // Read its block, so that the statements in it do not cause more messages.
        self.pos = self.pos.max(at + 1);
        if !self.at(Op::Colon) && !self.at(Op::LBrace) {
            self.skip_header(at);
        }
        if self.here(Op::Colon) || self.at(Op::LBrace) {
            let saved = (self.in_loop, self.in_handler);
            (self.in_loop, self.in_handler) = (true, true);
            self.block(at)?;
            (self.in_loop, self.in_handler) = saved;
            return Ok(Some(StmtKind::Pass));
        }
        Err(Reported)
    }

    /// Condition of `if`, `elif` and `while`. Errors are reported and end at the block.
    fn condition(&mut self, head: usize) -> P<Expr> {
        let span = self.after_prev();
        let dummy = Expr { kind: ExprKind::None, span };
        if self.broke() || self.at(Op::Colon) || self.tok().is_eof() {
            let word = self.word_text(head);
            self.error(span, format!("`{word}` needs a condition"), format!("`{word}` memerlukan syarat"));
            return Ok(dummy);
        }
        let place = self.place();
        let r = self.named_expr().and_then(|e| {
            if self.here(Op::Eq) {
                self.assign_in_condition()?;
            }
            Ok(e)
        });
        match r {
            Ok(e) => Ok(e),
            Err(_) => {
                self.restore(place);
                self.skip_header(head);
                if self.here(Op::Colon) || self.here(Op::LBrace) {
                    Ok(dummy)
                } else {
                    Err(Reported)
                }
            }
        }
    }

    fn if_stmt(&mut self) -> P<StmtKind> {
        let start = self.bump_kw();
        let cond = self.condition(start)?;
        let body = self.block(start)?;
        let mut branches = vec![(cond, body)];
        let mut orelse = None;
        loop {
            if self.clause(Kw::Elif, start) {
                let at = self.bump_kw();
                let cond = self.condition(at)?;
                branches.push((cond, self.block(at)?));
            } else if self.clause(Kw::Else, start) {
                let at = self.bump_kw();
                if self.here_kw(Kw::If) {
                    self.bump_kw();
                    let cond = self.condition(at)?;
                    branches.push((cond, self.block(at)?));
                    continue;
                }
                if !self.at(Op::Colon) && !self.at(Op::LBrace) && !self.broke() && starts_operand(self.tok()) && self.block_follows(self.pos) {
                    self.error(self.span(), "`else` has no condition", "`else` (`lainnya`) tidak punya syarat");
                    self.help("write `elif condition:`", "tulis `tapi_jika syarat:` atau `lainnya jika syarat:`");
                    self.skip_header(at);
                }
                orelse = Some(self.block(at)?);
                break;
            } else {
                break;
            }
        }
        Ok(StmtKind::If { branches, orelse })
    }

    /// The body of a loop and the block behind its `else`.
    fn loop_body(&mut self, at: usize) -> P<(Block, Option<Block>)> {
        let outer = std::mem::replace(&mut self.in_loop, true);
        let body = self.block(at);
        self.in_loop = outer;
        let body = body?;
        let mut orelse = None;
        if self.at_kw(Kw::Else) && self.clause(Kw::Else, at) {
            let at = self.bump_kw();
            orelse = Some(self.block(at)?);
        }
        Ok((body, orelse))
    }

    fn while_stmt(&mut self) -> P<StmtKind> {
        let at = self.bump_kw();
        let cond = self.condition(at)?;
        let (body, orelse) = self.loop_body(at)?;
        Ok(StmtKind::While { cond, body, orelse })
    }

    fn for_stmt(&mut self, is_async: bool) -> P<StmtKind> {
        let at = self.bump_kw();
        let place = self.place();
        let header = self.for_header();
        let (target, iter) = match header {
            Ok(h) => h,
            Err(_) => {
                self.restore(place);
                self.skip_header(at);
                if !self.here(Op::Colon) && !self.here(Op::LBrace) {
                    return Err(Reported);
                }
                let span = self.span_of(at);
                let dummy = Expr { kind: ExprKind::None, span };
                (dummy.clone(), dummy)
            }
        };
        let iter = if is_async { Expr { span: iter.span, kind: ExprKind::AsyncIter(Box::new(iter)) } } else { iter };
        let (body, orelse) = self.loop_body(at)?;
        Ok(StmtKind::For { target, iter, body, orelse })
    }

    /// `test "adds two numbers": ...`
    pub(super) fn test(&mut self) -> P<StmtKind> {
        let at = self.pos;
        let top = self.ctx.len() == 1;
        self.bump_kw();
        let place = self.place();
        self.scopes.insert(at, *self.scope.last().unwrap_or(&MODULE_SCOPE));
        self.scope.push(at);
        (self.in_func, self.in_lambda, self.in_async, self.in_loop, self.in_handler) = (true, false, true, false, false);
        let text = match &self.tok().kind {
            Tok::Str(text) => text.to_string(),
            _ => String::new(),
        };
        let name = Ident { name: format!("{TEST}{text}").into(), span: self.span() };
        let plain = matches!(self.tok().kind, Tok::Str(_));
        self.bump();
        let body = self.block(at);
        let nl = self.nl;
        self.restore(place);
        self.nl = nl;
        let mut body = body?;
        if !top {
            self.error(name.span, "a test stands at the top of a file, not inside something else", "uji berada di tingkat atas berkas, bukan di dalam hal lain");
            return Err(Reported);
        }
        if !plain {
            self.error(name.span, "the name of a test is a plain text without values", "nama uji berupa teks biasa tanpa nilai");
            self.help("remove the `f`: the name is known before the program runs", "hapus `f`-nya: nama uji sudah harus ada sebelum program berjalan");
            return Err(Reported);
        }
        let doc = take_doc(&mut body);
        let is_async = scan::awaits(&body);
        let f = FuncDef {
            name,
            generics: vec![],
            params: vec![],
            ret: None,
            body: body.into(),
            export: false,
            decorators: vec![],
            cls: None,
            is_async,
            doc,
            span: self.span_from(at),
        };
        Ok(StmtKind::Func(Rc::new(f)))
    }

    fn for_header(&mut self) -> P<(Expr, Expr)> {
        let mut paren = None;
        if self.here(Op::LParen) {
            let Some(close) = self.pair(self.pos) else { return Err(Reported) };
            if self.toks[self.pos..close].iter().any(|t| t.is(Op::Semi)) {
                let span = self.span_of(self.pos).to(self.span_of(close));
                self.error(span, "loops with `;` do not exist", "perulangan dengan `;` tidak ada");
                self.help(
                    "write `for i in range(0, n):`; other loops use `while`",
                    "tulis `untuk i dalam rentang(0, n):`; perulangan lain memakai `selama`",
                );
                self.pos = close + 1;
                return Err(Reported);
            }
            // `for (x in xs) {` against `for (a, b), c in xs:`
            let after = &self.toks[close + 1];
            if after.first || after.is(Op::Colon) || after.is(Op::LBrace) {
                paren = Some(self.open()?);
            }
        }
        // `for (var x in xs)`; the variable is new either way.
        if self.at_kw(Kw::Var) && self.ahead(1).name().is_some() && self.ahead(1).kw() != Some(Kw::In) {
            self.bump_kw();
        }
        let target = self.loop_target()?;
        self.expect_in()?;
        let iter = if paren.is_none() && self.at_end() {
            return self.expected("something to loop over", "sesuatu untuk diulang");
        } else {
            self.expr_list()?
        };
        if let Some(b) = paren {
            self.close(b, "", "")?;
        }
        Ok((target, iter))
    }

    // ---------------------------------------------------------------- try

    fn try_stmt(&mut self) -> P<StmtKind> {
        let start = self.bump_kw();
        let body = self.block(start)?;
        let mut handlers: Vec<Handler> = vec![];
        let mut finally = None;
        let mut group = None;
        while self.clause(Kw::Except, start) {
            let at = self.bump_kw();
            let star = self.here(Op::Star);
            if star {
                self.mark(self.pos, mark::POSTFIX);
                self.bump();
            }
            let mut missing = star;
            if *group.get_or_insert(star) != star {
                self.error(
                    self.span_of(at),
                    "one `try` cannot have both `except` and `except*`",
                    "satu `try` (`coba`) tidak bisa punya `except` dan `except*` (`tangkap*`) sekaligus",
                );
            }
            let place = self.place();
            let (types, name) = match self.handler_header() {
                Ok(h) => h,
                Err(_) => {
                    self.restore(place);
                    self.skip_header(at);
                    if !self.here(Op::Colon) && !self.here(Op::LBrace) {
                        return Err(Reported);
                    }
                    missing = false;
                    (vec![], None)
                }
            };
            let outer = std::mem::replace(&mut self.in_handler, true);
            let body = self.block(at);
            self.in_handler = outer;
            if missing && types.is_empty() {
                self.error(self.span_of(at), "`except*` needs the type of an error", "`except*` (`tangkap*`) memerlukan tipe galat");
            } else if handlers.last().is_some_and(|h| h.types.is_empty()) {
                self.error(
                    self.span_of(at),
                    "this handler is never reached: the one before it catches every error",
                    "penangkap ini tidak pernah tercapai: yang sebelumnya menangkap semua galat",
                );
            }
            handlers.push(Handler { types, name, body: body?, span: self.span_from(at) });
        }
        let mut orelse = None;
        if self.at_kw(Kw::Else) && self.clause(Kw::Else, start) {
            let at = self.bump_kw();
            let block = self.block(at)?;
            if handlers.is_empty() {
                self.error(self.span_of(at), "`else` after `try` needs an `except` before it", "`else` (`lainnya`) setelah `try` (`coba`) memerlukan `except` (`tangkap`) sebelumnya");
                self.help("put the code at the end of the `try` block", "letakkan kodenya di akhir blok `coba`");
            }
            orelse = Some(block);
        }
        if self.clause(Kw::Finally, start) {
            let at = self.bump_kw();
            finally = Some(self.block(at)?);
        }
        if handlers.is_empty() && finally.is_none() {
            self.error(
                self.span_of(start),
                "`try` needs `except` or `finally`",
                "`try` (`coba`) memerlukan `except` (`tangkap`) atau `finally` (`akhirnya`)",
            );
        }
        if group == Some(true) {
            handlers = vec![self.group_handler(handlers, start)];
        }
        Ok(StmtKind::Try { body, handlers, orelse, finally })
    }

    /// The handlers `except* A, B as e: ...` of one `try`:
    ///
    /// ```text
    /// except as error:
    ///     parts = error.__parts()
    ///     if parts.__take(lambda x: isinstance(x, (A, B))):
    ///         e = parts.__group()
    ///         ...
    ///     parts.__end()
    /// ```
    fn group_handler(&mut self, handlers: Vec<Handler>, start: usize) -> Handler {
        let whole = self.span_from(start);
        self.withs += 1;
        let number = self.withs;
        let name = |what: &str| Ident { name: format!("__{what}{number}").into(), span: whole };
        let var = |n: &Ident, span: Span| Expr { kind: ExprKind::Name(n.name.clone()), span };
        let (error, parts, one) = (name("error"), name("parts"), name("one"));
        let arg = |value: Expr| Arg { name: None, value };
        let call = |obj: &Ident, method: &str, args: Vec<Arg>, span: Span| {
            let callee = ExprKind::Attr { obj: Box::new(var(obj, span)), name: Ident { name: method.into(), span }, optional: false };
            Expr { kind: ExprKind::Call { callee: Box::new(Expr { kind: callee, span }), args }, span }
        };
        let assign = |to: &Ident, value: Expr| Stmt { span: value.span, kind: StmtKind::Assign { targets: vec![var(to, to.span)], value } };
        let mut body = vec![assign(&parts, call(&error, "__parts", vec![], self.span_of(start)))];
        for h in handlers {
            let at = h.types.first().map_or(h.span, |t| t.span);
            let types = h.types.into_iter().filter_map(|t| self.class_of(t)).collect();
            let types = Expr { kind: ExprKind::Tuple(types), span: at };
            let test = Expr { kind: ExprKind::Name("isinstance".into()), span: at };
            let test = Expr { kind: ExprKind::Call { callee: Box::new(test), args: vec![arg(var(&one, at)), arg(types)] }, span: at };
            let param = Param { name: one.clone(), ty: None, default: None, star: false, named: false, rest: false };
            let test = Expr { kind: ExprKind::Lambda { params: vec![param], body: LambdaBody::Expr(Box::new(test)) }, span: at };
            let mut block = vec![];
            if let Some(n) = &h.name {
                block.push(assign(n, call(&parts, "__group", vec![], n.span)));
            }
            block.extend(h.body);
            let branches = vec![(call(&parts, "__take", vec![arg(test)], at), block)];
            body.push(Stmt { kind: StmtKind::If { branches, orelse: None }, span: h.span });
        }
        let end = call(&parts, "__end", vec![], self.span_of(start));
        body.push(Stmt { span: end.span, kind: StmtKind::Expr(end) });
        Handler { types: vec![], name: Some(error), body, span: whole }
    }

    /// The class of an error as `isinstance` takes it.
    fn class_of(&mut self, t: TypeExpr) -> Option<Expr> {
        let span = t.span;
        match t.kind {
            TypeExprKind::Name { path, args } if args.is_empty() => path.into_iter().map(|n| (n.span, n)).fold(None, |obj, (at, n)| {
                let kind = match obj {
                    None => ExprKind::Name(n.name),
                    Some(o) => ExprKind::Attr { obj: Box::new(o), name: n, optional: false },
                };
                Some(Expr { kind, span: at })
            }),
            _ => {
                self.error(span, "the class of an error is expected here", "di sini diperlukan kelas galat");
                None
            }
        }
    }

    /// `with open(path) as f:` closes `f` whatever happens in the block:
    ///
    /// ```text
    /// w = open(path)
    /// f = w.__enter()
    /// left = false
    /// try: ...
    /// except as e:
    ///     if w: { left = true; if not w.__exit(e): raise }
    ///     else: { left = true; w.__exit(e); raise }
    /// finally:
    ///     if w: { if not left: w.__exit(none) }
    ///     else: f.close()
    /// ```
    ///
    /// The checker knows the type of `w`. It takes the `except` only for a class with `__exit__`, there
    /// the first branch if that method can answer that the error is dealt with, and one of the
    /// branches in `finally`.
    ///
    /// `async with` awaits `__aenter` and `__aexit` instead and has no second branch in `finally`.
    fn with_stmt(&mut self, out: &mut Block, is_async: bool) -> P<()> {
        let start = self.bump_kw();
        let place = self.place();
        let items = match self.with_items() {
            Ok(items) => items,
            Err(_) => {
                self.restore(place);
                self.skip_header(start);
                if !self.here(Op::Colon) && !self.here(Op::LBrace) {
                    return Err(Reported);
                }
                vec![]
            }
        };
        let mut body = self.block(start)?;
        let whole = self.span_from(start);
        self.withs += 1;
        let number = self.withs;
        for (n, (target, value)) in items.into_iter().enumerate().rev() {
            if let Some(types) = self.suppressed(&value).filter(|_| !is_async) {
                let handlers = vec![Handler { types, name: None, body: vec![], span: value.span }];
                body = vec![Stmt { kind: StmtKind::Try { body, handlers, orelse: None, finally: None }, span: whole }];
                continue;
            }
            let span = value.span;
            let name = |what: &str| Name::from(format!("__{what}{number}_{n}"));
            let var = |what: &str| Expr { kind: ExprKind::Name(name(what)), span };
            let st = |kind: StmtKind| Stmt { kind, span };
            let call = |obj: Expr, method: &str, args: Vec<Expr>| {
                let callee = ExprKind::Attr { obj: Box::new(obj), name: Ident { name: method.into(), span }, optional: false };
                let args = args.into_iter().map(|value| Arg { name: None, value }).collect();
                Expr { kind: ExprKind::Call { callee: Box::new(Expr { kind: callee, span }), args }, span }
            };
            let when = |cond: Expr, body: Block, orelse: Option<Block>| st(StmtKind::If { branches: vec![(cond, body)], orelse });
            let not = |e: Expr| Expr { kind: ExprKind::Not(Box::new(e)), span };
            let assign = |target: Expr, value: Expr| st(StmtKind::Assign { targets: vec![target], value });
            let truth = |b: bool| Expr { kind: ExprKind::Bool(b), span };
            let left = || assign(var("left"), truth(true));
            let (enter, leave) = if is_async { ("__aenter", "__aexit") } else { ("__enter", "__exit") };
            let wait = |e: Expr| if is_async { Expr { kind: ExprKind::Await(Box::new(e)), span } } else { e };
            let exit = || wait(call(var("with"), leave, vec![var("error")]));
            let raise = || st(StmtKind::Raise(None, None));

            let maybe = vec![left(), when(not(exit()), vec![raise()], None)];
            let never = vec![left(), st(StmtKind::Expr(exit())), raise()];
            let error = Ident { name: name("error"), span };
            let handler = Handler { types: vec![], name: Some(error), body: vec![when(var("with"), maybe, Some(never))], span };
            let done = wait(call(var("with"), leave, vec![Expr { kind: ExprKind::None, span }]));
            let done = when(not(var("left")), vec![st(StmtKind::Expr(done))], None);
            let entered = match &target {
                Some(t) if matches!(t.kind, ExprKind::Name(_)) => t.clone(),
                _ => var("with"),
            };
            let close = vec![st(StmtKind::Expr(call(entered, "close", vec![])))];
            let finally = Some(vec![if is_async { done } else { when(var("with"), vec![done], Some(close)) }]);
            let enter = wait(call(var("with"), enter, vec![]));
            body = vec![
                assign(var("with"), value),
                match target {
                    Some(t) => assign(t, enter),
                    None => st(StmtKind::Expr(enter)),
                },
                assign(var("left"), truth(false)),
                Stmt { kind: StmtKind::Try { body, handlers: vec![handler], orelse: None, finally }, span: whole },
            ];
        }
        out.append(&mut body);
        Ok(())
    }

    /// The error types of `contextlib.suppress(A, B)`.
    fn suppressed(&self, e: &Expr) -> Option<Vec<TypeExpr>> {
        fn path(e: &Expr) -> Option<Vec<Ident>> {
            match &e.kind {
                ExprKind::Name(n) => Some(vec![Ident { name: n.clone(), span: e.span }]),
                ExprKind::Attr { obj, name, optional: false } => {
                    let mut p = path(obj)?;
                    p.push(name.clone());
                    Some(p)
                }
                _ => None,
            }
        }
        let ExprKind::Call { callee, args } = &e.kind else { return None };
        let callee = path(callee)?;
        if &*callee.last()?.name != "suppress" || args.is_empty() || !self.toks.iter().any(|t| t.word().is_some_and(|w| &**w == "contextlib")) {
            return None;
        }
        args.iter().map(|a| Some(TypeExpr { kind: TypeExprKind::Name { path: path(&a.value)?, args: vec![] }, span: a.value.span })).collect()
    }

    /// `a as x, b as y`; the name is optional. Brackets around all of it are fine.
    fn with_items(&mut self) -> P<Vec<(Option<Expr>, Expr)>> {
        if self.here(Op::LParen) {
            let after = self.pair(self.pos).map(|c| &self.toks[c + 1]);
            if after.is_some_and(|t| !t.first && (t.is(Op::Colon) || t.is(Op::LBrace))) {
                let b = self.open()?;
                let mut items = vec![];
                while self.pair(b.0) != Some(self.pos) {
                    items.push(self.with_item()?);
                    if !self.more(b.0) {
                        break;
                    }
                }
                self.close(b, "`,` or ", "`,` atau ")?;
                return Ok(items);
            }
        }
        let mut items = vec![];
        loop {
            items.push(self.with_item()?);
            if !self.eat_comma() {
                return Ok(items);
            }
        }
    }

    fn with_item(&mut self) -> P<(Option<Expr>, Expr)> {
        let value = self.expr()?;
        if !self.at_kw(Kw::As) || (self.nl && self.broke()) {
            return Ok((None, value));
        }
        self.bump_kw();
        let target = if self.at(Op::LParen) {
            // `with pair() as (a, b), open(path) as f:`
            self.loop_name()?
        } else if self.ahead(1).is(Op::Dot) {
            // `with open(path) as self.file:`
            self.expr()?
        } else {
            let n = self.decl_name("the opened value", "nilai yang dibuka")?;
            Expr { kind: ExprKind::Name(n.name), span: n.span }
        };
        Ok((Some(target), value))
    }

    /// A function that begins further up has a parameter of this name: `def safe(f, exc): ... except exc:`.
    fn is_param(&self, name: &str) -> bool {
        let is = |t: &Token| t.name().is_some_and(|n| **n == *name);
        (0..self.pos).filter(|i| self.toks[*i].hard_kw() == Some(Kw::Def)).any(|i| self.pair(i + 2).is_some_and(|end| self.toks[i + 2..end].iter().any(is)))
    }

    /// `A, B as e`, `(A, B) as e` or nothing.
    fn handler_header(&mut self) -> P<(Vec<TypeExpr>, Option<Ident>)> {
        let mut types = vec![];
        let mut name = None;
        if self.at(Op::Colon) || self.at(Op::LBrace) || self.broke() {
            return Ok((types, name));
        }
        if self.at(Op::LParen) {
            let b = self.open()?;
            while self.pair(b.0) != Some(self.pos) && !self.at_kw(Kw::As) {
                types.push(self.ty()?);
                if !self.more(b.0) {
                    break;
                }
            }
            if self.at_kw(Kw::As) {
                self.bump_kw();
                name = Some(self.decl_name("the error", "galat")?);
            }
            self.close(b, "`,` or ", "`,` atau ")?;
            if self.at(Op::Comma) && self.ahead(1).name().is_some_and(|n| NAMES_OF_ERRORS.contains(&&**n)) {
                self.bump();
                types.push(self.ty()?);
            }
        } else if !self.at_kw(Kw::As) {
            types.push(self.ty()?);
            while self.eat(Op::Comma) {
                types.push(self.ty()?);
            }
        }
        if name.is_none() && self.here_kw(Kw::As) {
            self.bump_kw();
            name = Some(self.decl_name("the error", "galat")?);
        }
        if name.is_none() {
            // `catch (e) {`, `except ValueError, e:`
            if let Some((TypeExpr { kind: TypeExprKind::Name { path, args }, span }, before)) = types.split_last() {
                let n = path[0].name.clone();
                if path.len() == 1 && args.is_empty() && NAMES_OF_ERRORS.contains(&&*n) && !self.is_param(&n) {
                    let span = *span;
                    let class = match before {
                        [one] => &self.src[one.span.lo as usize..one.span.hi as usize],
                        [] => "Error",
                        _ => "(A, B)",
                    };
                    self.error(span, format!("`{n}` stands where the type of the error is expected"), format!("`{n}` berada di tempat tipe galat"));
                    self.help(format!("write `except {class} as {n}`"), format!("tulis `tangkap {class} sebagai {n}`"));
                    let id = Ident { name: n, span };
                    types.pop();
                    return Ok((types, Some(id)));
                }
            }
            if !self.broke() && self.tok().name().is_some() {
                let n = self.word_text(self.pos);
                self.error(self.span(), format!("expected `as` before `{n}`"), format!("seharusnya ada `as` (`sebagai`) sebelum `{n}`"));
                self.help(format!("write `except Error as {n}`"), format!("tulis `tangkap Error sebagai {n}`"));
                return Err(Reported);
            }
        }
        Ok((types, name))
    }

    // -------------------------------------------------------------- match

    fn match_stmt(&mut self) -> P<StmtKind> {
        let start = self.bump_kw();
        let place = self.place();
        let subject = match self.expr_list() {
            Ok(e) => e,
            Err(_) => {
                self.restore(place);
                self.skip_header(start);
                if !self.here(Op::Colon) && !self.here(Op::LBrace) {
                    return Err(Reported);
                }
                Expr { kind: ExprKind::None, span: self.span_of(start) }
            }
        };
        let mut arms = vec![];
        let errors = self.diags.len();
        self.block_of(start, false, &mut |p| {
            let arm = p.arm()?;
            arms.push(arm);
            Ok(())
        })?;
        if arms.is_empty() && self.diags.len() == errors {
            self.error(self.span_of(start), "this `match` has no `case`", "`match` (`cocokkan`) ini tidak punya `case` (`kasus`)");
        }
        Ok(StmtKind::Match { subject, arms })
    }

    fn arm(&mut self) -> P<MatchArm> {
        let at = self.pos;
        let default = self.at_kw(Kw::Else) || self.tok().word().is_some_and(|w| &**w == "default");
        if default {
            let word = self.word_text(at);
            self.error(self.span(), format!("`{word}` is not used in `match`"), format!("`{word}` tidak dipakai di dalam `match` (`cocokkan`)"));
            self.help("write `case _:`", "tulis `kasus _:`");
            let span = self.span();
            self.bump();
            let body = self.block(at)?;
            let patterns = vec![Pattern { kind: PatternKind::Wildcard, span }];
            return Ok(MatchArm { patterns, guard: None, body, span: self.span_from(at) });
        }
        if !self.at_kw(Kw::Case) {
            let _ = self.expected::<()>("`case`", "`case` (`kasus`)");
            self.help("every branch is written `case pattern:`", "setiap cabang ditulis `kasus pola:`");
            return Err(Reported);
        }
        self.bump_kw();
        let place = self.place();
        let header = self.arm_header();
        let (patterns, guard) = match header {
            Ok(h) => h,
            Err(_) => {
                self.restore(place);
                self.skip_header(at);
                if !self.here(Op::Colon) && !self.here(Op::LBrace) {
                    return Err(Reported);
                }
                (vec![], None)
            }
        };
        if self.here(Op::FatArrow) || self.here(Op::Arrow) {
            let text = self.word_text(self.pos);
            self.error(self.span(), format!("a case ends with `:`, not with `{text}`"), format!("sebuah case diakhiri `:`, bukan `{text}`"));
            return Err(Reported);
        }
        let body = self.block(at)?;
        Ok(MatchArm { patterns, guard, body, span: self.span_from(at) })
    }

    fn arm_header(&mut self) -> P<(Vec<Pattern>, Option<Expr>)> {
        if self.at(Op::Colon) || self.broke() {
            return self.expected("a pattern", "pola");
        }
        let at = self.pos;
        let mut patterns = vec![];
        if self.at(Op::Star) {
            patterns.push(self.rest_pattern(false)?);
            if !self.here(Op::Comma) {
                return self.expected("`,` behind the rest", "`,` di belakang sisanya");
            }
        } else {
            patterns.push(self.pattern()?);
            while self.eat(Op::Pipe) {
                patterns.push(self.pattern()?);
            }
            if self.here_kw(Kw::As) {
                patterns = vec![self.as_pattern(at, patterns)?];
            }
        }
        if self.here(Op::Comma) {
            patterns = vec![self.open_pattern(at, patterns)?];
        }
        let mut guard = None;
        if self.here_kw(Kw::If) {
            self.bump_kw();
            let e = self.named_expr()?;
            if self.here(Op::Eq) {
                self.assign_in_condition()?;
            }
            guard = Some(e);
        }
        Ok((patterns, guard))
    }

    /// `case 0, *rest:`, a tuple without parentheses; `first`: the alternatives of its first part, already read.
    fn open_pattern(&mut self, at: usize, first: Vec<Pattern>) -> P<Pattern> {
        let mut parts = vec![self.as_pattern(at, first)?];
        while self.here(Op::Comma) {
            self.bump();
            if self.at(Op::Colon) || self.at(Op::LBrace) || self.broke() || self.at_kw(Kw::If) {
                break;
            }
            if self.at(Op::Star) {
                let seen = parts.iter().any(|p| matches!(p.kind, PatternKind::Rest(_)));
                parts.push(self.rest_pattern(seen)?);
            } else {
                parts.push(self.inner_pattern()?);
            }
        }
        Ok(Pattern { kind: PatternKind::Tuple(parts), span: self.span_from(at) })
    }

    /// `a | b as name` with the alternatives already read.
    fn as_pattern(&mut self, at: usize, mut alts: Vec<Pattern>) -> P<Pattern> {
        let one = match alts.pop() {
            Some(p) if alts.is_empty() => p,
            last => {
                alts.extend(last);
                Pattern { kind: PatternKind::Or(alts), span: self.span_from(at) }
            }
        };
        if !self.here_kw(Kw::As) {
            return Ok(one);
        }
        self.bump_kw();
        let name = self.decl_name("a variable", "variabel")?;
        self.bind(&name.name);
        Ok(Pattern { kind: PatternKind::As(Box::new(one), name), span: self.span_from(at) })
    }

    /// A pattern inside another one: alternatives and `as` belong to it.
    fn inner_pattern(&mut self) -> P<Pattern> {
        let at = self.pos;
        let mut alts = vec![self.pattern()?];
        while self.at(Op::Pipe) {
            self.bump();
            alts.push(self.pattern()?);
        }
        self.as_pattern(at, alts)
    }

    fn pattern(&mut self) -> P<Pattern> {
        self.enter()?;
        let start = self.pos;
        let kind = self.pattern_kind()?;
        self.leave();
        Ok(Pattern { kind, span: self.span_from(start) })
    }

    /// `*rest` or `*_`
    fn rest_pattern(&mut self, seen: bool) -> P<Pattern> {
        let start = self.pos;
        self.mark(start, mark::UNARY);
        self.bump();
        let name = self.plain_name("the rest", "sisanya")?;
        let span = self.span_from(start);
        if seen {
            return self.fail(span, "a pattern can have only one `*`", "sebuah pola hanya boleh punya satu `*`");
        }
        if &*name.name == "_" {
            return Ok(Pattern { kind: PatternKind::Rest(None), span });
        }
        self.bind(&name.name);
        Ok(Pattern { kind: PatternKind::Rest(Some(name)), span })
    }

    /// `{"kind": "circle", "r": r}`
    fn dict_pattern(&mut self) -> P<PatternKind> {
        let b = self.open()?;
        let mut out = vec![];
        while self.pair(b.0) != Some(self.pos) {
            if self.at(Op::StarStar) {
                let rest = self.rest_pattern(false)?;
                out.push((Expr { kind: ExprKind::None, span: rest.span }, rest));
                self.eat(Op::Comma);
                if self.pair(b.0) != Some(self.pos) {
                    return self.fail(self.span(), "`**name` must be the last part of the pattern", "`**nama` harus menjadi bagian terakhir pola");
                }
                break;
            }
            if !matches!(self.tok().kind, Tok::Int(_) | Tok::Float(_) | Tok::Str(_) | Tok::Op(Op::Minus)) && !matches!(self.tok().kw(), Some(Kw::True | Kw::False)) {
                return self.expected("a key: a number or a text", "kunci: angka atau teks");
            }
            let key = self.binary_literal()?;
            if !self.at(Op::Colon) {
                return self.expected("`:` between key and pattern", "`:` di antara kunci dan pola");
            }
            self.bump();
            out.push((key, self.inner_pattern()?));
            if !self.more(b.0) {
                break;
            }
        }
        self.close(b, "`,` or ", "`,` atau ")?;
        Ok(PatternKind::Dict(out))
    }

    /// `rest`: one of them may be `*name`.
    fn sub_patterns(&mut self, rest: bool) -> P<Vec<Pattern>> {
        let b = self.open()?;
        let mut out: Vec<Pattern> = vec![];
        while self.pair(b.0) != Some(self.pos) {
            let start = self.pos;
            if rest && self.at(Op::Star) {
                let seen = out.iter().any(|p| matches!(p.kind, PatternKind::Rest(_)));
                out.push(self.rest_pattern(seen)?);
            } else if !rest && self.tok().word().is_some() && self.ahead(1).is(Op::Eq) {
                let name = self.plain_name("a field", "field")?;
                self.mark(self.pos, mark::TIGHT);
                self.bump();
                let kind = PatternKind::Field(name, Box::new(self.inner_pattern()?));
                out.push(Pattern { kind, span: self.span_from(start) });
            } else {
                out.push(self.inner_pattern()?);
            }
            if self.at(Op::Eq) {
                return self.expected("`,` or the end of the pattern", "`,` atau akhir pola");
            }
            if !self.more(b.0) {
                break;
            }
        }
        self.close(b, "`,` or ", "`,` atau ")?;
        Ok(out)
    }

    fn pattern_kind(&mut self) -> P<PatternKind> {
        let literal = |p: &mut Self| -> P<PatternKind> {
            let e = p.binary_literal()?;
            Ok(PatternKind::Literal(e))
        };
        let t = self.tok();
        match &t.kind {
            Tok::Int(_) | Tok::Float(_) | Tok::Str(_) | Tok::Bytes(_) | Tok::Bad | Tok::Op(Op::Minus) => return literal(self),
            Tok::FStr(_) => {
                return self.fail(self.span(), "an f-string cannot be a pattern", "f-string tidak bisa menjadi pola");
            }
            Tok::Op(Op::LParen) => {
                let mut items = self.sub_patterns(true)?;
                let comma = self.toks[self.pos - 2].is(Op::Comma);
                return match items.pop() {
                    None => Ok(PatternKind::Tuple(vec![])),
                    Some(one) if items.is_empty() && !comma && !matches!(one.kind, PatternKind::Rest(_)) => Ok(one.kind),
                    Some(last) => {
                        items.push(last);
                        Ok(PatternKind::Tuple(items))
                    }
                };
            }
            Tok::Op(Op::LBracket) => return Ok(PatternKind::List(self.sub_patterns(true)?)),
            Tok::Op(Op::LBrace) => return self.dict_pattern(),
            _ => {}
        }
        if matches!(t.kw(), Some(Kw::True | Kw::False | Kw::None)) {
            return literal(self);
        }
        let Some(name) = t.name().cloned() else {
            return self.expected("a pattern", "pola");
        };
        if &*name == "_" && !self.ahead(1).is(Op::Dot) {
            self.bump();
            return Ok(PatternKind::Wildcard);
        }
        let mut path = vec![Ident { name, span: self.span() }];
        self.bump();
        while self.here(Op::Dot) {
            self.bump();
            let Some(name) = self.tok().word().cloned() else {
                return self.expected("a name after `.`", "nama setelah `.`");
            };
            path.push(Ident { name, span: self.span() });
            self.bump();
        }
        if self.here(Op::LParen) {
            self.mark(self.pos, mark::POSTFIX);
            let args = self.sub_patterns(false)?;
            return Ok(PatternKind::Variant { path, args: Some(args), value: None });
        }
        if path.len() > 1 {
            let value = path[1..].iter().fold(Expr { kind: ExprKind::Name(path[0].name.clone()), span: path[0].span }, |obj, name| {
                let span = Span { hi: name.span.hi, ..obj.span };
                Expr { kind: ExprKind::Attr { obj: Box::new(obj), name: name.clone(), optional: false }, span }
            });
            return Ok(PatternKind::Variant { path, args: None, value: Some(Box::new(value)) });
        }
        let Some(one) = path.pop() else { return Err(Reported) };
        self.bind(&one.name);
        Ok(PatternKind::Name(one))
    }

    /// Literal of a pattern, possibly a negative number.
    fn binary_literal(&mut self) -> P<Expr> {
        let negative = self.at(Op::Minus);
        if negative && !matches!(self.ahead(1).kind, Tok::Int(_) | Tok::Float(_)) {
            self.bump();
            return self.expected("a number", "angka");
        }
        // Binds tighter than `|`, which separates patterns.
        self.binary(u8::MAX)
    }

    // ------------------------------------------------------- declarations

    /// `var x: T = v`, `const X = v`, `var a, b = t`
    fn declaration(&mut self, kw: Kw) -> P<StmtKind> {
        let at = self.bump_kw();
        let kind = if kw == Kw::Const { DeclKind::Const } else { DeclKind::Var };
        // `let mut x`, `const int x`
        if let (Some(a), Some(_)) = (self.tok().word().cloned(), self.ahead(1).name()) {
            if !self.ahead(1).first && self.ahead(1).kw() != Some(Kw::In) && (self.ahead(2).is(Op::Eq) || &*a == "mut") {
                let name = self.word_text(self.pos + 1);
                if &*a == "mut" {
                    self.error(self.span(), "`mut` is not needed", "`mut` tidak diperlukan");
                    self.help("every variable made with `var` can be changed", "setiap variabel yang dibuat dengan `var` bisa diubah");
                    self.bump();
                } else {
                    self.error(self.span(), "the type stands behind the name", "tipe ditulis setelah nama");
                    self.help(format!("write `{name}: {a}`"), format!("tulis `{name}: {a}`"));
                    return Err(Reported);
                }
            }
        }
        let target = self.loop_target()?;
        let mut ty = None;
        if self.here(Op::Colon) {
            self.bump();
            ty = Some(self.ty()?);
            if matches!(target.kind, ExprKind::Tuple(_)) {
                self.error(target.span, "several names cannot share one type annotation", "beberapa nama tidak bisa berbagi satu anotasi tipe");
                self.help("declare them one by one", "deklarasikan satu per satu");
            }
        }
        let mut value = None;
        if self.eat(Op::Eq) {
            if self.at_end() {
                return self.expected("a value after `=`", "nilai setelah `=`");
            }
            let e = self.expr_list()?;
            if self.here(Op::Eq) {
                let word = self.word_text(at);
                self.error(self.span(), "expected the end of the statement, found `=`", "pernyataan seharusnya berakhir, bukan `=`");
                self.help(
                    format!("declare one variable per `{word}`, each on its own line"),
                    format!("deklarasikan satu variabel per `{word}`, masing-masing di barisnya sendiri"),
                );
                return Err(Reported);
            }
            value = Some(e);
        }
        if value.is_none() {
            let n = self.src.get(target.span.lo as usize..target.span.hi as usize).unwrap_or("x").to_string();
            if kind == DeclKind::Const {
                self.error(target.span, "a constant needs a value", "konstanta memerlukan nilai");
            } else if ty.is_none() && self.at_end() {
                self.error(target.span, format!("`{n}` needs a value or a type"), format!("`{n}` memerlukan nilai atau tipe"));
                self.help(format!("write `var {n} = 0` or `var {n}: int`"), format!("tulis `var {n} = 0` atau `var {n}: int`"));
            }
        }
        let mut ty = ty;
        ty.iter_mut().for_each(|t| special_dict(t, value.as_ref()));
        Ok(StmtKind::Decl { kind, target, ty, value })
    }

    /// `Grid = list[list[int]]`, `Id = int`, `Maybe = Node | None` at the top of a file: Python's old
    /// way to write `type Grid = ...`. Also `Grid: TypeAlias = ...`.
    fn names_type(&self) -> bool {
        const BASIC: [&str; 5] = ["int", "float", "str", "bool", "bytes"];
        const GENERIC: [&str; 12] =
            ["list", "dict", "set", "tuple", "frozenset", "List", "Dict", "Set", "Tuple", "FrozenSet", "Optional", "Callable"];
        // `Baris = kamus[teks, bulat]`
        let english = |n: &Name| {
            let id = || dialect::find("id").and_then(|d| d.library_canonical(n));
            self.words.library(n).copied().or_else(|| id().map(Name::new)).unwrap_or(*n)
        };
        let Some(name) = self.tok().name() else { return false };
        if self.ctx.len() != 1 || self.in_func {
            return false;
        }
        if self.ahead(1).is(Op::Colon) {
            return self.ahead(2).name().is_some_and(|n| &**n == "TypeAlias") && self.ahead(3).is(Op::Eq);
        }
        if !self.ahead(1).is(Op::Eq) || !name.starts_with(char::is_uppercase) {
            return false;
        }
        let ends = |i: usize| self.toks[i].is_eof() || self.toks[i].first || self.toks[i].is(Op::Semi);
        let given = |n: &Name| self.toks.windows(2).filter(|w| w[0].first && w[1].is(Op::Eq) && w[0].name() == Some(n)).count();
        let at = self.pos + 2;
        let Some(head) = self.ahead(2).name().filter(|_| given(name) == 1) else { return false };
        let word = english(head);
        if BASIC.contains(&&*word) && ends(at + 1) {
            return true;
        }
        let mut end = at + 1;
        if self.toks[end].is(Op::LBracket) {
            let Some(close) = self.pair(end) else { return false };
            end = close + 1;
        }
        if self.toks[end].is(Op::Pipe) && self.toks[end + 1].kw() == Some(Kw::None) {
            return ends(end + 2);
        }
        // `class Stack[T]`, `class Stack(Generic[T])`
        let class = |w: &[Token]| {
            matches!(w[0].kw(), Some(Kw::Class | Kw::Struct))
                && w[1].name() == Some(head)
                && (w[2].is(Op::LBracket) || w[3].name().is_some_and(|n| &**n == "Generic"))
        };
        let known = GENERIC.contains(&&*word) && given(head) == 0;
        end > at + 1 && ends(end) && (known || self.toks.windows(4).any(class))
    }

    fn type_alias(&mut self) -> P<StmtKind> {
        if self.at_kw(Kw::Type) && !self.ahead(1).is(Op::Eq) && !self.ahead(1).is(Op::Colon) {
            self.bump_kw();
        }
        let name = self.decl_name("a type", "tipe")?;
        let generics = self.generics()?;
        if self.eat(Op::Colon) {
            self.bump();
        }
        self.expect(Op::Eq)?;
        if self.at_end() {
            return self.expected("a type after `=`", "tipe setelah `=`");
        }
        let ty = self.ty()?;
        Ok(StmtKind::TypeAlias { name, generics, ty })
    }

    // ------------------------------------------------------------ imports

    fn module_path(&mut self) -> P<Vec<Ident>> {
        if self.here(Op::Dot) {
            self.error(self.span(), "relative imports with `.` do not exist", "impor relatif dengan `.` tidak ada");
            self.help(
                "modules next to this file are found by their name",
                "modul di sebelah berkas ini ditemukan lewat namanya",
            );
            return Err(Reported);
        }
        let mut path = vec![self.plain_name("a module", "modul")?];
        while self.eat(Op::Dot) {
            let Some(name) = self.tok().word().cloned() else {
                return self.expected("a name after `.`", "nama setelah `.`");
            };
            path.push(Ident { name, span: self.span() });
            self.bump();
        }
        Ok(path)
    }

    fn import(&mut self, out: &mut Block) -> P<()> {
        self.bump_kw();
        let mut nothing = self.at_end();
        loop {
            let start = self.pos;
            if let Tok::Str(path) = self.tok().kind.clone() {
                let span = self.span();
                self.bump();
                if self.here_kw(Kw::As) {
                    self.error(self.span(), "a file import has no `as`", "impor berkas tidak punya `as` (`sebagai`)");
                    self.help("write `import name as other` to get a namespace", "tulis `impor nama sebagai lain` untuk mendapat ruang nama");
                    return Err(Reported);
                }
                if path.trim().is_empty() {
                    self.error(span, "the name of the file is empty", "nama berkasnya kosong");
                }
                out.push(Stmt { kind: StmtKind::Import(Import::File { path: path.to_string(), span }), span });
            } else if self.here(Op::LBrace) || self.here(Op::Star) {
                self.error(self.span(), "this is not how names are imported", "bukan begini cara mengimpor nama");
                self.help("write `from module import a, b`", "tulis `dari modul impor a, b`");
                return Err(Reported);
            } else {
                if nothing {
                    return self.expected("the name of a module", "nama modul");
                }
                let path = self.module_path()?;
                let mut alias = None;
                if self.here_kw(Kw::As) {
                    self.bump_kw();
                    alias = Some(self.decl_name("a module", "modul")?);
                } else if self.here_kw(Kw::From) {
                    let names = self.word_text(start);
                    let module = self.ahead(1);
                    let module = module.word().map_or("module".to_string(), |w| w.to_string());
                    self.error(self.span(), "the module comes first", "modul disebut lebih dulu");
                    self.help(format!("write `from {module} import {names}`"), format!("tulis `dari {module} impor {names}`"));
                    return Err(Reported);
                } else if let Some(first) = path.first().cloned() {
                    self.bind(&first.name);
                }
                let span = self.span_from(start);
                out.push(Stmt { kind: StmtKind::Import(Import::Module { path, alias }), span });
            }
            if !self.eat_comma() {
                return Ok(());
            }
            // The comma continues the line.
            nothing = self.list_ends();
        }
    }

    fn from_import(&mut self) -> P<Import> {
        self.bump_kw();
        if let Tok::Str(path) = self.tok().kind.clone() {
            let stem = path.trim_end_matches(".wr").replace(['/', '\\'], ".");
            self.error(self.span(), "`from` needs the name of a module, not a file name", "`from` (`dari`) memerlukan nama modul, bukan nama berkas");
            self.help(format!("write `from {stem} import ...`, or `import \"{path}\"` for all names"), format!("tulis `dari {stem} impor ...`, atau `impor \"{path}\"` untuk semua nama"));
            return Err(Reported);
        }
        let path = self.module_path()?;
        if !self.here_kw(Kw::Import) {
            return self.expected("`import`", "`import` (`impor`)");
        }
        self.bump_kw();
        if self.here(Op::Star) {
            self.bump();
            return Ok(Import::From { path, names: vec![] });
        }
        let paren = if self.here(Op::LParen) { Some(self.open()?) } else { None };
        let mut names = vec![];
        loop {
            let name = self.plain_name("something to import", "sesuatu untuk diimpor")?;
            let mut alias = None;
            if self.here_kw(Kw::As) {
                self.bump_kw();
                alias = Some(self.decl_name("something to import", "sesuatu untuk diimpor")?);
            } else {
                self.bind(&name.name);
            }
            names.push((name, alias));
            let more = match paren {
                Some(b) => self.more(b.0),
                None => self.eat_comma() && !self.list_ends(),
            };
            if !more {
                break;
            }
        }
        if let Some(b) = paren {
            self.close(b, "`,` or ", "`,` atau ")?;
        }
        Ok(Import::From { path, names })
    }

    // -------------------------------------------------- simple statements

    /// Everything that does not start with a keyword.
    fn simple(&mut self) -> P<StmtKind> {
        let start = self.pos;
        let t = self.tok();
        let next = self.ahead(1);
        let next_here = !next.first && !next.is_eof();
        if t.is(Op::At) {
            let decorators = self.decorators()?;
            if self.at_kw(Kw::Class) || self.at_kw(Kw::Struct) {
                let is_struct = self.at_kw(Kw::Struct);
                return Ok(StmtKind::Class(Rc::new(self.class(is_struct, start, decorators)?)));
            }
            if !self.at_def() {
                return self.expected("`def` or `class` after a decorator", "`def` (`fungsi`) atau `class` (`kelas`) setelah dekorator");
            }
            return Ok(StmtKind::Func(Rc::new(self.func(start, false, decorators, false)?)));
        }
        if t.is(Op::Ellipsis) {
            self.bump();
            return Ok(StmtKind::Pass);
        }
        if let Some(word) = t.name().cloned() {
            if self.words.is_print(&word) && !self.is_hidden(&word) {
                if self.at_print_list() {
                    return self.print();
                }
                if self.ahead(1).is(Op::Shr) {
                    self.error(self.span(), "`print >>file, x` is Python 2", "`print >>berkas, x` adalah bentuk Python 2");
                    self.help("write `print(x, file=sys.stderr)`", "tulis `cetak(x, file=sys.stderr)`");
                    return Err(Reported);
                }
            }
            if &*word == "alias" && next_here && next.name().is_some() && self.ahead(2).is(Op::Eq) {
                self.bump();
                let name = self.decl_name("an alias", "alias")?;
                self.expect(Op::Eq)?;
                let target = self.plain_name("a function", "fungsi")?;
                return Ok(StmtKind::Alias { name, target });
            }
        }
        if t.is(Op::PlusPlus) || t.is(Op::MinusMinus) {
            return self.increment(start, true);
        }
        if self.names_type() {
            return self.type_alias();
        }
        if let Some(c) = self.named_tuple()? {
            return Ok(StmtKind::Class(Rc::new(c)));
        }
        let e = self.expr_list()?;
        if self.broke() {
            return Ok(StmtKind::Expr(e));
        }
        let Some(op) = self.tok().op() else {
            if self.at_div_assign() {
                self.check_target(&e, true)?;
                self.bump_kw();
                self.mark(self.pos, mark::POSTFIX);
                self.bump();
                return self.aug(BinOp::FloorDiv, e);
            }
            return Ok(StmtKind::Expr(e));
        };
        match op {
            Op::Eq => self.assign(e),
            Op::Colon => self.annotated(start, e),
            Op::ColonEq => {
                self.error(self.span(), "`:=` is meant for the middle of an expression", "`:=` hanya untuk di tengah ekspresi");
                self.help("a statement assigns with `=`", "sebuah pernyataan memberi nilai dengan `=`");
                self.check_target(&e, false)?;
                self.bump();
                let value = self.expr_list()?;
                Ok(StmtKind::Assign { targets: vec![e], value })
            }
            Op::CoalesceEq => {
                self.error(self.span(), "WeaR has no `??=`", "WeaR tidak mengenal `??=`");
                self.help("write `x = x ?? value`", "tulis `x = x ?? nilai`");
                Err(Reported)
            }
            Op::PlusPlus | Op::MinusMinus => self.increment(start, false),
            op => match assign_op(op) {
                Some(b) => {
                    self.check_target(&e, true)?;
                    self.bump();
                    self.aug(b, e)
                }
                None => Ok(StmtKind::Expr(e)),
            },
        }
    }

    fn aug(&mut self, op: BinOp, target: Expr) -> P<StmtKind> {
        if self.at_end() {
            return self.expected("a value", "nilai");
        }
        let value = self.expr_list()?;
        Ok(StmtKind::AugAssign { op, target, value })
    }

    /// `x++` and `++x`
    fn increment(&mut self, start: usize, prefix: bool) -> P<StmtKind> {
        let at = self.pos;
        let plus = self.at(Op::PlusPlus);
        self.bump();
        if prefix {
            self.binary(u8::MAX)?;
        }
        let span = self.span_of(at);
        let (op, text) = if plus { ("++", "+= 1") } else { ("--", "-= 1") };
        let name = if prefix { self.span_from(at + 1) } else { self.span_of(start).to(self.span_of(at - 1)) };
        let name = self.src.get(name.lo as usize..name.hi as usize).unwrap_or("x").to_string();
        self.error(span, format!("WeaR has no `{op}`"), format!("WeaR tidak mengenal `{op}`"));
        self.help(format!("write `{name} {text}`"), format!("tulis `{name} {text}`"));
        Ok(StmtKind::Pass)
    }

    fn assign(&mut self, first: Expr) -> P<StmtKind> {
        let mut targets = vec![first];
        loop {
            // The last expression is the value, all others are targets.
            if let Some(t) = targets.last().cloned() {
                self.check_target(&t, false)?;
                self.bind_target(&t);
            }
            self.bump(); // `=`
            if self.at_end() {
                return self.expected("a value after `=`", "nilai setelah `=`");
            }
            let e = self.expr_list()?;
            if !self.here(Op::Eq) {
                return Ok(StmtKind::Assign { targets, value: e });
            }
            if targets.len() >= MAX_CHAIN {
                return self.fail(self.span(), "this statement is too long", "pernyataan ini terlalu panjang");
            }
            targets.push(e);
        }
    }

    /// `x: T = v`
    fn annotated(&mut self, start: usize, target: Expr) -> P<StmtKind> {
        self.no_pipe(&target)?;
        let next = self.ahead(1);
        let field = matches!(&target.kind, ExprKind::Attr { optional: false, .. });
        if next.first || next.is_eof() || !(matches!(target.kind, ExprKind::Name(_)) || field) {
            return Err(self.unexpected_after(start));
        }
        self.bind_target(&target);
        self.bump();
        let mut ty = self.ty()?;
        let mut value = None;
        if self.eat(Op::Eq) {
            if self.at_end() {
                return self.expected("a value after `=`", "nilai setelah `=`");
            }
            value = Some(self.expr_list()?);
        }
        special_dict(&mut ty, value.as_ref());
        if field && value.is_none() {
            self.error(target.span, "a field that is declared here needs a value", "field yang dideklarasikan di sini memerlukan nilai");
            self.help("fields without a value are declared in the class body", "field tanpa nilai dideklarasikan di isi kelas");
        }
        Ok(StmtKind::Decl { kind: DeclKind::Bare, target, ty: Some(ty), value })
    }

    /// `x |> _[0] = 1`
    fn no_pipe(&mut self, e: &Expr) -> P<()> {
        if !self.no_targets.contains(&e.span) {
            return Ok(());
        }
        self.fail(e.span, "the result of `|>` is a value, it cannot be changed", "hasil `|>` adalah nilai, tidak bisa diubah")
    }

    /// Reports expressions that cannot be assigned to.
    fn check_target(&mut self, e: &Expr, single: bool) -> P<()> {
        self.no_pipe(e)?;
        let (en, id) = match &e.kind {
            ExprKind::Name(_) | ExprKind::Index { .. } | ExprKind::Attr { optional: false, .. } => return Ok(()),
            ExprKind::Slice { .. } => return Ok(()),
            ExprKind::Tuple(items) | ExprKind::List(items) if !single && !items.is_empty() => {
                for i in items {
                    match &i.kind {
                        ExprKind::Star(e) => self.check_target(e, true)?,
                        _ => self.check_target(i, false)?,
                    }
                }
                return self.one_star(items);
            }
            ExprKind::Tuple(_) | ExprKind::List(_) => ("several values at once", "beberapa nilai sekaligus"),
            ExprKind::Attr { .. } => ("`?.`", "`?.`"),
            ExprKind::Call { .. } => ("the result of a call", "hasil pemanggilan"),
            ExprKind::Bool(_) | ExprKind::None => ("a keyword", "kata kunci"),
            ExprKind::Int(_) | ExprKind::Float(_) | ExprKind::Str(_) | ExprKind::FString(_) => ("a literal", "nilai literal"),
            ExprKind::Unwrap(_) => ("`x!`", "`x!`"),
            ExprKind::Compare(..) => ("a comparison", "perbandingan"),
            _ => ("an expression", "ekspresi"),
        };
        self.error(e.span, format!("cannot assign to {en}"), format!("tidak bisa memberi nilai pada {id}"));
        match &e.kind {
            ExprKind::Unwrap(_) => self.help("assign without the `!`", "beri nilai tanpa `!`"),
            ExprKind::Attr { .. } => self.help("test the object with `if x is not none:` first", "periksa objeknya dulu dengan `jika x bukan kosong:`"),
            _ => {}
        }
        Err(Reported)
    }

    // -------------------------------------------------------------- print

    /// At `print`: does the statement form without parentheses follow?
    fn at_print_list(&self) -> bool {
        let next = self.ahead(1);
        if next.is(Op::PipeTo) {
            return false;
        }
        if next.first || next.is_eof() || next.is(Op::Semi) || next.is(Op::RBrace) {
            return true; // an empty line
        }
        if !starts_operand(next) {
            return false;
        }
        if !next.is(Op::LParen) {
            // `print => x` is a lambda with an unfortunate parameter name.
            return true;
        }
        let Some(close) = self.pair(self.pos + 1) else { return false };
        let after = &self.toks[close + 1];
        let chained = after.is(Op::Dot) || after.is(Op::QDot);
        // `print("a") if ready else print("b")`
        let call = self.tok().hi == next.lo && matches!(after.kw(), Some(Kw::If | Kw::And | Kw::Or));
        !(call || after.is_eof() || (after.first && !chained) || after.is(Op::Semi) || after.is(Op::RBrace))
    }

    /// `print a, b`
    fn print(&mut self) -> P<StmtKind> {
        let start = self.pos;
        self.use_name(start);
        let span = self.span();
        self.bump();
        let mut args = vec![];
        if !self.at_end() {
            loop {
                if self.tok().word().is_some() && self.ahead(1).is(Op::Eq) {
                    self.error(self.span(), "named arguments of `print` need parentheses", "argumen bernama pada `print` (`cetak`) memerlukan tanda kurung");
                    self.help("write `print(a, b, sep=\", \")`", "tulis `cetak(a, b, sep=\", \")`");
                    return Err(Reported);
                }
                args.push(Arg { name: None, value: self.expr()? });
                if !self.eat(Op::Comma) || self.list_ends() {
                    break;
                }
            }
        }
        let callee = Box::new(Expr { kind: ExprKind::Name("print".into()), span });
        Ok(StmtKind::Expr(Expr { kind: ExprKind::Call { callee, args }, span: self.span_from(start) }))
    }
}

/// `x: dict[str, list[int]] = defaultdict(list)`: Python's annotation names the base class, but the
/// variable shall keep what is special about its value.
pub(super) fn special_dict(ty: &mut TypeExpr, value: Option<&Expr>) {
    let Some(ExprKind::Call { callee, .. }) = value.map(|v| &v.kind) else { return };
    let mut path = match &callee.kind {
        ExprKind::Attr { obj, .. } => match &obj.kind {
            ExprKind::Name(n) => vec![Ident { name: n.clone(), span: obj.span }],
            _ => return,
        },
        _ => vec![],
    };
    let last = match &callee.kind {
        ExprKind::Name(n) | ExprKind::Attr { name: Ident { name: n, .. }, .. } => n.clone(),
        _ => return,
    };
    let TypeExprKind::Name { path: old, args } = &mut ty.kind else { return };
    if args.len() != 2 || !matches!(&*old[old.len() - 1].name, "dict" | "kamus" | "Dict" | "Mapping" | "MutableMapping") {
        return;
    }
    match &*last {
        "defaultdict" | "DefaultDict" => {}
        "Counter" => args.truncate(1),
        _ => return,
    }
    path.push(Ident { name: last, span: callee.span });
    *old = path;
}
