//! Expressions.

use super::*;
use crate::token::FTok;

/// Binding strength of the binary operators.
mod level {
    pub const COALESCE: u8 = 1;
    pub const OR: u8 = 2;
    pub const AND: u8 = 3;
    pub const NOT: u8 = 4;
    pub const COMPARE: u8 = 5;
    pub const BIT_OR: u8 = 6;
    pub const BIT_XOR: u8 = 7;
    pub const BIT_AND: u8 = 8;
    pub const SHIFT: u8 = 9;
    pub const ADD: u8 = 10;
    pub const MUL: u8 = 11;
}

#[derive(Clone, Copy)]
enum Infix {
    Coalesce,
    Or,
    And,
    Cmp(CmpOp),
    Bin(BinOp),
}

/// True if an operand can start with this token.
pub(super) fn starts_operand(t: &Token) -> bool {
    match &t.kind {
        Tok::Int(_) | Tok::Float(_) | Tok::Str(_) | Tok::FStr(_) | Tok::Bad => true,
        Tok::Word { kw, soft, .. } => {
            *soft || matches!(kw, None | Some(Kw::True | Kw::False | Kw::None | Kw::Not | Kw::Lambda))
        }
        Tok::Op(op) => matches!(
            op,
            Op::LParen | Op::LBracket | Op::LBrace | Op::Minus | Op::Plus | Op::Tilde | Op::Bang | Op::PlusPlus | Op::MinusMinus
        ),
        Tok::Eof => false,
    }
}

/// An operand starts here and nothing in front of it could take it as its right side or arguments.
fn starts_value(t: &Token) -> bool {
    match &t.kind {
        Tok::Int(_) | Tok::Float(_) | Tok::Str(_) | Tok::FStr(_) => true,
        Tok::Word { kw, .. } => matches!(kw, None | Some(Kw::True | Kw::False | Kw::None | Kw::Lambda)),
        _ => false,
    }
}

impl Parser<'_> {
    /// A complete expression that must fill all tokens (inside an f-string).
    pub(super) fn whole_expr(&mut self) -> P<Expr> {
        let e = self.expr_list()?;
        if self.tok().is_eof() {
            return Ok(e);
        }
        if self.pos > 0 && self.toks[self.pos - 1].is(Op::Bang) {
            if let Some(w @ ("r" | "s" | "a")) = self.tok().word().map(|w| &**w) {
                let call = if w == "s" { "str" } else { "repr" };
                let span = self.span_of(self.pos - 1).to(self.span());
                self.error(
                    span,
                    format!("`!{w}` conversions do not exist here"),
                    format!("konversi `!{w}` tidak ada di sini"),
                );
                self.help(format!("write `{{{call}(x)}}`"), format!("tulis `{{{call}(x)}}`"));
                return Err(Reported);
            }
        }
        self.expected("the end of the expression", "akhir ekspresi")
    }

    /// One expression, or several with commas between them, which make a tuple.
    pub(super) fn expr_list(&mut self) -> P<Expr> {
        let start = self.pos;
        let first = self.expr()?;
        if !self.here(Op::Comma) {
            return Ok(first);
        }
        let mut items = vec![first];
        while self.eat(Op::Comma) {
            // A comma at the end of a line continues on the next one.
            if self.list_ends() {
                break;
            }
            items.push(self.expr()?);
        }
        Ok(Expr { kind: ExprKind::Tuple(items), span: self.span_from(start) })
    }

    /// After a comma outside brackets: nothing follows.
    pub(super) fn list_ends(&self) -> bool {
        let t = self.tok();
        t.is_eof()
            || t.op().is_some_and(|o| {
                o.is_closer() || matches!(o, Op::Semi | Op::Colon | Op::Eq)
            })
    }

    /// `lambda`, `a if c else b` and everything that binds tighter.
    pub(super) fn expr(&mut self) -> P<Expr> {
        self.enter()?;
        let start = self.pos;
        let e = if self.at_lambda() { self.lambda()? } else { self.conditional(start)? };
        if self.here(Op::Arrow) {
            self.error(self.span(), "functions inside an expression are written with `=>`", "fungsi di dalam ekspresi ditulis dengan `=>`");
            self.help("for example `x => x + 1` or `(a, b) => a + b`", "misalnya `x => x + 1` atau `(a, b) => a + b`");
            return Err(Reported);
        }
        self.leave();
        Ok(e)
    }

    fn conditional(&mut self, start: usize) -> P<Expr> {
        let then = self.binary(level::COALESCE)?;
        if !self.here_kw(Kw::If) {
            return Ok(then);
        }
        let at = self.bump_kw();
        let cond = self.binary(level::COALESCE)?;
        if !self.here_kw(Kw::Else) {
            if self.tok().kind == Tok::Bad {
                return Err(Reported);
            }
            let (fe, fi) = self.found();
            let span = if self.at_end() { self.after_prev() } else { self.span() };
            self.error(
                span,
                format!("expected `else`, found {fe}"),
                format!("seharusnya `else` (`lainnya`), bukan {fi}"),
            );
            self.note(
                self.span_of(at),
                "a conditional expression needs both values: `a if condition else b`",
                "ekspresi bersyarat memerlukan kedua nilai: `a jika syarat lainnya b`",
            );
            return Err(Reported);
        }
        self.bump_kw();
        let other = self.expr()?;
        let kind = ExprKind::Cond { cond: Box::new(cond), then: Box::new(then), other: Box::new(other) };
        Ok(Expr { kind, span: self.span_from(start) })
    }

    /// The infix operator at the current position and how many tokens it has.
    fn infix(&self) -> Option<(u8, Infix, usize)> {
        if self.broke() {
            return None;
        }
        let bin = |l, op| Some((l, Infix::Bin(op), 1));
        let cmp = |op, n| Some((level::COMPARE, Infix::Cmp(op), n));
        let t = self.tok();
        match &t.kind {
            Tok::Op(op) => match op {
                Op::Coalesce => Some((level::COALESCE, Infix::Coalesce, 1)),
                Op::OrOr => Some((level::OR, Infix::Or, 1)),
                Op::AndAnd => Some((level::AND, Infix::And, 1)),
                Op::EqEq | Op::EqEqEq => cmp(CmpOp::Eq, 1),
                Op::NotEq | Op::NotEqEq | Op::LtGt => cmp(CmpOp::Ne, 1),
                Op::Lt => cmp(CmpOp::Lt, 1),
                Op::Le => cmp(CmpOp::Le, 1),
                Op::Gt => cmp(CmpOp::Gt, 1),
                Op::Ge => cmp(CmpOp::Ge, 1),
                Op::Pipe => bin(level::BIT_OR, BinOp::BitOr),
                Op::Caret => bin(level::BIT_XOR, BinOp::BitXor),
                Op::Amp => bin(level::BIT_AND, BinOp::BitAnd),
                Op::Shl => bin(level::SHIFT, BinOp::Shl),
                Op::Shr => bin(level::SHIFT, BinOp::Shr),
                Op::Plus => bin(level::ADD, BinOp::Add),
                Op::Minus => bin(level::ADD, BinOp::Sub),
                // `a++b` is `a + +b`; at the end of a statement `x++` is reported there.
                Op::PlusPlus | Op::MinusMinus => {
                    let next = self.ahead(1);
                    let op = if *op == Op::PlusPlus { BinOp::Add } else { BinOp::Sub };
                    if next.first || !starts_operand(next) {
                        return None;
                    }
                    bin(level::ADD, op)
                }
                Op::Star => bin(level::MUL, BinOp::Mul),
                Op::Slash => bin(level::MUL, BinOp::Div),
                Op::Percent => bin(level::MUL, BinOp::Mod),
                Op::Bang if self.ahead(1).kw() == Some(Kw::In) => cmp(CmpOp::NotIn, 2),
                _ => None,
            },
            Tok::Word { text, kw, .. } => match kw {
                Some(Kw::And) => Some((level::AND, Infix::And, 1)),
                Some(Kw::Or) => Some((level::OR, Infix::Or, 1)),
                Some(Kw::In) => cmp(CmpOp::In, 1),
                Some(Kw::Not) if self.ahead(1).kw() == Some(Kw::In) => cmp(CmpOp::NotIn, 2),
                Some(Kw::Is) if self.ahead(1).kw() == Some(Kw::Not) => cmp(CmpOp::IsNot, 2),
                // `x bukan kosong`: after an operand the Indonesian word means "is not".
                Some(Kw::Not) if &**text == "bukan" => cmp(CmpOp::IsNot, 1),
                Some(Kw::Is) => cmp(CmpOp::Is, 1),
                Some(Kw::Div) if !self.at_div_assign() => bin(level::MUL, BinOp::FloorDiv),
                None if &**text == "instanceof" => cmp(CmpOp::Is, 1),
                _ => None,
            },
            _ => None,
        }
    }

    /// `div=` written without a space.
    pub(super) fn at_div_assign(&self) -> bool {
        let next = self.ahead(1);
        self.at_kw(Kw::Div) && next.is(Op::Eq) && !next.space
    }

    /// Moves over an infix operator, with a message for spellings from other languages.
    fn bump_infix(&mut self, n: usize) {
        let i = self.pos;
        if n == 1 && self.at_kw(Kw::Not) {
            self.mark(i, mark::IS_NOT);
        }
        for _ in 0..n {
            self.bump_kw();
        }
        let span = self.span_from(i);
        let (wrong, right) = match self.toks[i].op() {
            Some(Op::EqEqEq) => ("===", "=="),
            Some(Op::NotEqEq) => ("!==", "!="),
            Some(Op::LtGt) => ("<>", "!="),
            Some(Op::Bang) => ("!in", "not in"),
            None if self.toks[i].kw().is_none() => ("instanceof", "is"),
            _ => return,
        };
        self.error(span, format!("WeaR has no `{wrong}`"), format!("WeaR tidak mengenal `{wrong}`"));
        if right.len() == 2 && wrong.len() == 3 {
            self.help(
                format!("write `{right}`; values of different types are never equal by conversion"),
                format!("tulis `{right}`; nilai berbeda tipe tidak pernah dianggap sama lewat konversi"),
            );
        } else {
            self.help(format!("write `{right}`"), format!("tulis `{right}`"));
        }
    }

    /// Operators that bind at least as tight as `min`.
    pub(super) fn binary(&mut self, min: u8) -> P<Expr> {
        let start = self.pos;
        let mut lhs = if min <= level::NOT && (self.at_kw(Kw::Not) || self.at(Op::Bang)) {
            self.enter()?;
            if self.at(Op::Bang) {
                self.mark(start, mark::UNARY);
            }
            self.bump_kw();
            let e = self.binary(level::NOT)?;
            self.leave();
            Expr { kind: ExprKind::Not(Box::new(e)), span: self.span_from(start) }
        } else {
            self.unary()?
        };
        let mut links = 0;
        while let Some((lv, op, n)) = self.infix() {
            if lv < min {
                break;
            }
            links += 1;
            if links > MAX_CHAIN {
                self.error(self.span(), "this expression is too long", "ekspresi ini terlalu panjang");
                self.help("split it into several statements", "pecah menjadi beberapa pernyataan");
                return Err(Reported);
            }
            let sign = match self.tok().op() {
                Some(Op::PlusPlus) => Some(UnOp::Pos),
                Some(Op::MinusMinus) => Some(UnOp::Neg),
                _ => None,
            };
            let at = self.pos;
            self.bump_infix(n);
            if let Infix::Cmp(first) = op {
                let mut rest = vec![(first, self.operand(level::COMPARE + 1, at)?)];
                while let Some((_, Infix::Cmp(next), n)) = self.infix() {
                    let at = self.pos;
                    self.bump_infix(n);
                    rest.push((next, self.operand(level::COMPARE + 1, at)?));
                }
                lhs = Expr { kind: ExprKind::Compare(Box::new(lhs), rest), span: self.span_from(start) };
                continue;
            }
            // `??` groups to the right, everything else to the left.
            let mut rhs = match op {
                Infix::Coalesce => {
                    self.enter()?;
                    let e = self.operand(lv, at)?;
                    self.leave();
                    e
                }
                _ => self.operand(lv + 1, at)?,
            };
            if let Some(sign) = sign {
                let span = rhs.span;
                rhs = Expr { kind: ExprKind::Unary(sign, Box::new(rhs)), span };
            }
            let (l, r) = (Box::new(lhs), Box::new(rhs));
            let kind = match op {
                Infix::Coalesce => ExprKind::Coalesce(l, r),
                Infix::Or => ExprKind::Or(l, r),
                Infix::And => ExprKind::And(l, r),
                Infix::Bin(b) => ExprKind::Binary(b, l, r),
                Infix::Cmp(_) => return Err(Reported), // handled above
            };
            lhs = Expr { kind, span: self.span_from(start) };
        }
        Ok(lhs)
    }

    /// Right side of the infix operator at token `at`; may start on the next line.
    fn operand(&mut self, min: u8, at: usize) -> P<Expr> {
        let t = self.tok();
        let closer = t.op().is_some_and(|o| o.is_closer() || o == Op::Semi);
        if t.is_eof() || closer || (self.broke() && t.hard_kw().is_some_and(Kw::starts_statement)) {
            let op = self.word_text(at);
            return self.fail(
                self.span_of(at),
                format!("`{op}` needs a value on its right side"),
                format!("`{op}` memerlukan nilai di sisi kanannya"),
            );
        }
        self.binary(min)
    }

    fn unary(&mut self) -> P<Expr> {
        let start = self.pos;
        let op = match self.tok().op() {
            Some(Op::Minus) => UnOp::Neg,
            Some(Op::Plus) => UnOp::Pos,
            Some(Op::Tilde) => UnOp::BitNot,
            Some(Op::PlusPlus | Op::MinusMinus) => {
                // Two signs written together.
                self.enter()?;
                let sign = if self.at(Op::PlusPlus) { UnOp::Pos } else { UnOp::Neg };
                self.mark(start, mark::UNARY);
                self.bump();
                let e = self.unary()?;
                self.leave();
                let span = self.span_from(start);
                let inner = Expr { kind: ExprKind::Unary(sign, Box::new(e)), span };
                return Ok(Expr { kind: ExprKind::Unary(sign, Box::new(inner)), span });
            }
            Some(Op::Bang) => {
                self.enter()?;
                self.mark(start, mark::UNARY);
                self.bump();
                let e = self.unary()?;
                self.leave();
                return Ok(Expr { kind: ExprKind::Not(Box::new(e)), span: self.span_from(start) });
            }
            _ => return self.power(),
        };
        self.enter()?;
        self.mark(start, mark::UNARY);
        self.bump();
        let e = self.unary()?;
        self.leave();
        Ok(Expr { kind: ExprKind::Unary(op, Box::new(e)), span: self.span_from(start) })
    }

    fn power(&mut self) -> P<Expr> {
        let start = self.pos;
        let base = self.postfix()?;
        if !self.here(Op::StarStar) {
            return Ok(base);
        }
        self.enter()?;
        self.bump();
        let exp = self.unary()?;
        self.leave();
        let kind = ExprKind::Binary(BinOp::Pow, Box::new(base), Box::new(exp));
        Ok(Expr { kind, span: self.span_from(start) })
    }

    /// Calls, indices, attributes and `!`.
    fn postfix(&mut self) -> P<Expr> {
        let start = self.pos;
        let mut e = self.primary()?;
        let mut links = 0;
        loop {
            links += 1;
            if links > MAX_CHAIN {
                return self.fail(self.span(), "this expression is too long", "ekspresi ini terlalu panjang");
            }
            let t = self.tok();
            let Some(op) = t.op() else {
                // `t.0` reads as `t` followed by the number `.0`.
                if matches!(t.kind, Tok::Float(_)) && !t.space && self.src[t.lo as usize..].starts_with('.') {
                    let n = self.word_text(self.pos);
                    let n = n.trim_start_matches('.');
                    self.error(self.span(), "tuple elements are read with `[ ]`", "elemen tuple dibaca dengan `[ ]`");
                    self.help(format!("write `[{n}]`"), format!("tulis `[{n}]`"));
                    return Err(Reported);
                }
                break;
            };
            let continues = matches!(op, Op::Dot | Op::QDot) && self.ahead(1).word().is_some();
            if self.broke() && !continues {
                break;
            }
            let kind = match op {
                Op::LParen => {
                    self.mark(self.pos, mark::POSTFIX);
                    let args = self.args()?;
                    ExprKind::Call { callee: Box::new(e), args }
                }
                Op::LBracket => {
                    self.mark(self.pos, mark::POSTFIX);
                    self.subscript(e)?
                }
                Op::Dot | Op::QDot => {
                    self.bump();
                    let number = matches!(self.tok().kind, Tok::Float(_)) && !self.tok().space;
                    if self.at(Op::Dot) || number {
                        self.error(self.span(), "there is no `..` operator", "tidak ada operator `..`");
                        self.help("write `range(a, b)`, or `x[a:b]` for a slice", "tulis `rentang(a, b)`, atau `x[a:b]` untuk irisan");
                        return Err(Reported);
                    }
                    let Some(name) = self.tok().word().cloned().filter(|_| !self.broke()) else {
                        return self.expected("a name after `.`", "nama setelah `.`");
                    };
                    let span = self.span();
                    self.bump();
                    ExprKind::Attr { obj: Box::new(e), name: Ident { name, span }, optional: op == Op::QDot }
                }
                Op::Bang if !t.space => {
                    self.mark(self.pos, mark::POSTFIX);
                    self.bump();
                    ExprKind::Unwrap(Box::new(e))
                }
                Op::Question => return self.ternary_habit(),
                _ => break,
            };
            e = Expr { kind, span: self.span_from(start) };
        }
        Ok(e)
    }

    /// `c ? a : b`
    fn ternary_habit(&mut self) -> P<Expr> {
        let next = self.ahead(1);
        let in_index = next.is(Op::RBracket) || next.is(Op::Comma);
        if in_index {
            self.error(self.span(), "`T?` cannot be written inside an expression", "`T?` tidak bisa ditulis di dalam ekspresi");
            self.help(
                "annotate the variable instead, or name the type: `type MaybeInt = int?`",
                "beri tipe pada variabelnya, atau beri nama: `tipe MungkinInt = int?`",
            );
        } else {
            self.error(self.span(), "there is no `? :` operator", "tidak ada operator `? :`");
            self.help("write `a if condition else b`", "tulis `a jika syarat lainnya b`");
        }
        Err(Reported)
    }

    /// `(a, b, name=c)` of a call.
    pub(super) fn args(&mut self) -> P<Vec<Arg>> {
        let b = self.open()?;
        let mut args: Vec<Arg> = vec![];
        while self.pair(b.0) != Some(self.pos) {
            let at = self.pos;
            if self.at(Op::Star) || self.at(Op::StarStar) || self.at(Op::Ellipsis) {
                self.error(
                    self.span(),
                    "arguments cannot be unpacked from a list or dict",
                    "argumen tidak bisa dibongkar dari list atau dict",
                );
                self.help("pass the values one by one, or pass the list itself", "berikan nilainya satu per satu, atau berikan list-nya");
                return Err(Reported);
            }
            if self.tok().word().is_some() && self.ahead(1).is(Op::Eq) {
                let name = self.plain_name("an argument", "argumen")?;
                self.mark(self.pos, mark::TIGHT);
                self.bump();
                if args.iter().any(|a| a.name.as_ref().is_some_and(|n| n.name == name.name)) {
                    self.error(
                        name.span,
                        format!("the argument `{}` is given twice", name.name),
                        format!("argumen `{}` diberikan dua kali", name.name),
                    );
                }
                args.push(Arg { name: Some(name), value: self.expr()? });
            } else {
                let mut value = self.expr()?;
                if self.at_kw(Kw::For) {
                    let clauses = self.clauses()?;
                    let kind = ExprKind::GenExp { elt: Box::new(value), clauses };
                    value = Expr { kind, span: self.span_from(at) };
                }
                if self.at(Op::Eq) {
                    return self.fail(
                        self.span(),
                        "only a plain name can stand before `=` in a call",
                        "hanya nama biasa yang boleh berada sebelum `=` di dalam pemanggilan",
                    );
                }
                if args.iter().any(|a| a.name.is_some()) {
                    self.error(
                        value.span,
                        "positional arguments must come before named ones",
                        "argumen posisi harus berada sebelum argumen bernama",
                    );
                }
                if self.at(Op::Colon) && matches!(value.kind, ExprKind::Name(_)) {
                    self.error(self.span(), "named arguments are written with `=`", "argumen bernama ditulis dengan `=`");
                    self.help("write `name=value`", "tulis `nama=nilai`");
                    return Err(Reported);
                }
                args.push(Arg { name: None, value });
            }
            if !self.more(b.0) {
                break;
            }
        }
        self.close(b, "`,` or ", "`,` atau ")?;
        Ok(args)
    }

    /// `[i]`, `[a:b:c]` or `[T, U]`.
    fn subscript(&mut self, obj: Expr) -> P<ExprKind> {
        let b = self.open()?;
        let obj = Box::new(obj);
        if self.pair(b.0) == Some(self.pos) {
            return self.expected("an index", "indeks");
        }
        let part = |p: &mut Self| -> P<Option<Box<Expr>>> {
            if p.at(Op::Colon) || p.pair(b.0) == Some(p.pos) {
                return Ok(None);
            }
            Ok(Some(Box::new(p.expr()?)))
        };
        let at = self.pos;
        let first = part(self)?;
        if self.at(Op::Colon) {
            self.mark(self.pos, mark::SLICE);
            self.bump();
            let hi = part(self)?;
            let mut step = None;
            if self.at(Op::Colon) {
                self.mark(self.pos, mark::SLICE);
                self.bump();
                step = part(self)?;
            }
            self.close(b, "", "")?;
            return Ok(ExprKind::Slice { obj, lo: first, hi, step });
        }
        let Some(mut index) = first else {
            return self.expected("an index", "indeks");
        };
        if self.at(Op::Comma) {
            let mut items = vec![*index];
            while self.more(b.0) {
                items.push(self.expr()?);
            }
            index = Box::new(Expr { kind: ExprKind::Tuple(items), span: self.span_from(at) });
        }
        self.close(b, "", "")?;
        Ok(ExprKind::Index { obj, index })
    }

    /// `for x in xs if c for ...` of a comprehension.
    fn clauses(&mut self) -> P<Vec<CompClause>> {
        let mut out = vec![];
        loop {
            if self.at_kw(Kw::For) {
                self.bump_kw();
                let target = self.loop_target()?;
                self.expect_in()?;
                let iter = self.binary(level::COALESCE)?;
                out.push(CompClause::For { target, iter });
            } else if self.at_kw(Kw::If) && !out.is_empty() {
                self.bump_kw();
                out.push(CompClause::If(self.binary(level::COALESCE)?));
                if self.at_kw(Kw::Else) {
                    self.error(
                        self.span(),
                        "the filter of a comprehension has no `else`",
                        "penyaring dalam komprehensi tidak punya `else` (`lainnya`)",
                    );
                    self.help("put the condition in front: `[a if c else b for x in xs]`", "letakkan syarat di depan: `[a jika c lainnya b untuk x dalam xs]`");
                    return Err(Reported);
                }
            } else {
                return Ok(out);
            }
        }
    }

    /// Variables of a `for`: names, possibly nested in parentheses.
    pub(super) fn loop_target(&mut self) -> P<Expr> {
        let start = self.pos;
        let first = self.loop_name()?;
        if !self.here(Op::Comma) {
            return Ok(first);
        }
        let mut items = vec![first];
        while self.eat(Op::Comma) {
            if self.at_kw(Kw::In) && !self.ahead(1).is(Op::Comma) {
                break;
            }
            items.push(self.loop_name()?);
        }
        Ok(Expr { kind: ExprKind::Tuple(items), span: self.span_from(start) })
    }

    fn loop_name(&mut self) -> P<Expr> {
        let start = self.pos;
        if self.tok().hard_kw() == Some(Kw::In) {
            return self.expected("a loop variable", "variabel perulangan");
        }
        if self.at(Op::LParen) {
            let b = self.open()?;
            let mut items = vec![];
            while self.pair(b.0) != Some(self.pos) {
                items.push(self.loop_name()?);
                if !self.more(b.0) {
                    break;
                }
            }
            let single = items.len() == 1 && !self.toks[self.pos - 1].is(Op::Comma);
            self.close(b, "`,` or ", "`,` atau ")?;
            return match items.pop() {
                Some(e) if single => Ok(e),
                None => self.fail(self.span_from(start), "expected a name", "seharusnya ada nama"),
                Some(last) => {
                    items.push(last);
                    Ok(Expr { kind: ExprKind::Tuple(items), span: self.span_from(start) })
                }
            };
        }
        let name = self.decl_name("a loop variable", "variabel perulangan")?;
        Ok(Expr { kind: ExprKind::Name(name.name), span: name.span })
    }

    pub(super) fn expect_in(&mut self) -> P<()> {
        if self.here_kw(Kw::In) {
            self.bump_kw();
            return Ok(());
        }
        let of = self.tok().word().is_some_and(|w| &**w == "of");
        if of || self.here(Op::Colon) || self.here(Op::Eq) {
            let text = self.word_text(self.pos);
            self.error(
                self.span(),
                format!("expected `in`, found `{text}`"),
                format!("seharusnya `in` (`dalam`), bukan `{text}`"),
            );
            self.help("a loop is written `for x in xs:` or `for i in range(10):`", "perulangan ditulis `untuk x dalam xs:` atau `untuk i dalam rentang(10):`");
            if of {
                self.bump();
                return Ok(());
            }
            return Err(Reported);
        }
        self.expected("`in`", "`in` (`dalam`)")
    }

    // ------------------------------------------------------------ lambdas

    fn at_lambda(&self) -> bool {
        let t = self.tok();
        match &t.kind {
            Tok::Word { kw: Some(Kw::Lambda), soft: false, .. } => true,
            Tok::Word { .. } => self.ahead(1).is(Op::FatArrow) && t.name().is_some(),
            Tok::Op(Op::LParen) => self.pair(self.pos).is_some_and(|c| self.toks[c + 1].is(Op::FatArrow)),
            _ => false,
        }
    }

    fn lambda(&mut self) -> P<Expr> {
        let start = self.pos;
        let mut params = vec![];
        if self.tok().hard_kw() == Some(Kw::Lambda) {
            self.bump_kw();
            while !self.at(Op::Colon) {
                let name = self.decl_name("a parameter", "parameter")?;
                let mut default = None;
                if self.here(Op::Eq) {
                    self.mark(self.pos, mark::TIGHT);
                    self.bump();
                    default = Some(self.expr()?);
                }
                params.push(Param { name, ty: None, default });
                if !self.eat(Op::Comma) {
                    break;
                }
            }
            if self.here(Op::FatArrow) {
                self.error(self.span(), "`lambda` is followed by `:`", "`lambda` diikuti `:`");
                self.help("write `lambda x: x + 1` or `x => x + 1`", "tulis `lambda x: x + 1` atau `x => x + 1`");
                self.bump();
            } else {
                self.expect(Op::Colon)?;
            }
        } else {
            if self.at(Op::LParen) {
                params = self.params(false)?;
            } else {
                let name = self.decl_name("a parameter", "parameter")?;
                params.push(Param { name, ty: None, default: None });
            }
            self.expect(Op::FatArrow)?;
        }
        self.check_params(&params);
        let saved = (self.in_func, self.in_loop, self.in_handler);
        (self.in_func, self.in_loop, self.in_handler) = (true, false, false);
        let body = if self.at(Op::LBrace) && !self.brace_is_dict() {
            let at = self.pos;
            LambdaBody::Block(Rc::new(self.block(at)?))
        } else {
            LambdaBody::Expr(Box::new(self.lambda_value()?))
        };
        (self.in_func, self.in_loop, self.in_handler) = saved;
        Ok(Expr { kind: ExprKind::Lambda { params, body }, span: self.span_from(start) })
    }

    /// `{` after `=>` starts a block, unless what follows can only be a dict.
    fn brace_is_dict(&self) -> bool {
        matches!(self.ahead(1).kind, Tok::Str(_) | Tok::FStr(_) | Tok::Int(_) | Tok::Float(_)) && self.ahead(2).is(Op::Colon)
    }

    fn lambda_value(&mut self) -> P<Expr> {
        let t = self.tok();
        let next = self.ahead(1);
        let word = t.word().cloned();
        let print = word.as_ref().is_some_and(|w| self.words.is_print(w));
        let statement = t.hard_kw().is_some_and(Kw::starts_statement);
        if statement || (print && starts_operand(next) && !next.first && !next.is(Op::LParen)) {
            let w = word.unwrap_or_else(|| "return".into());
            self.error(
                self.span(),
                format!("`{w}` is a statement; here only an expression can stand"),
                format!("`{w}` adalah pernyataan; di sini hanya boleh ada ekspresi"),
            );
            self.help("put statements in braces: `() => { ... }`", "letakkan pernyataan dalam kurung kurawal: `() => { ... }`");
            return Err(Reported);
        }
        let e = self.expr()?;
        let assign = !self.broke() && self.tok().op().is_some_and(|o| o == Op::Eq || stmt::assign_op(o).is_some());
        if assign && matches!(e.kind, ExprKind::Name(_) | ExprKind::Attr { .. } | ExprKind::Index { .. }) {
            self.error(
                self.span(),
                "an assignment is a statement; here only an expression can stand",
                "penugasan adalah pernyataan; di sini hanya boleh ada ekspresi",
            );
            self.help("put it in braces: `() => { x = 1 }`", "letakkan dalam kurung kurawal: `() => { x = 1 }`");
            return Err(Reported);
        }
        Ok(e)
    }

    // ----------------------------------------------------------- operands

    fn primary(&mut self) -> P<Expr> {
        let start = self.pos;
        let kind = match self.tok().kind.clone() {
            Tok::Int(v) => {
                self.bump();
                ExprKind::Int(v)
            }
            Tok::Float(v) => {
                self.bump();
                ExprKind::Float(v)
            }
            Tok::Bad => {
                self.bump();
                ExprKind::None // reported by the lexer
            }
            Tok::Str(_) | Tok::FStr(_) => self.strings(),
            Tok::Op(Op::LParen) => return self.paren(),
            Tok::Op(Op::LBracket) => self.list()?,
            Tok::Op(Op::LBrace) => self.dict_or_set()?,
            Tok::Word { text, kw, soft } => return self.word_operand(text, kw, soft),
            Tok::Op(Op::Pipe) if self.ahead(1).name().is_some() => {
                self.error(self.span(), "functions inside an expression are written with `=>`", "fungsi di dalam ekspresi ditulis dengan `=>`");
                self.help("for example `x => x + 1`", "misalnya `x => x + 1`");
                return Err(Reported);
            }
            _ => return self.expected("an expression", "ekspresi"),
        };
        Ok(Expr { kind, span: self.span_from(start) })
    }

    fn word_operand(&mut self, text: Rc<str>, kw: Option<Kw>, soft: bool) -> P<Expr> {
        let start = self.pos;
        let span = self.span();
        let lit = |kind| Ok(Expr { kind, span });
        match kw {
            Some(Kw::True) => {
                self.bump_kw();
                return lit(ExprKind::Bool(true));
            }
            Some(Kw::False) => {
                self.bump_kw();
                return lit(ExprKind::Bool(false));
            }
            Some(Kw::None) => {
                self.bump_kw();
                return lit(ExprKind::None);
            }
            Some(Kw::SelfKw) if self.in_method => {
                self.bump_kw();
                return lit(ExprKind::Name("self".into()));
            }
            Some(Kw::Not) => {
                self.error(span, "`not` needs parentheses here", "`not` (`bukan`) memerlukan tanda kurung di sini");
                self.help("write `(not x)`", "tulis `(bukan x)`");
                self.enter()?;
                self.bump_kw();
                let e = self.binary(level::NOT)?;
                self.leave();
                return Ok(Expr { kind: ExprKind::Not(Box::new(e)), span: self.span_from(start) });
            }
            Some(Kw::Lambda) if !soft => {
                self.error(span, format!("`{text}` needs parentheses here"), format!("`{text}` memerlukan tanda kurung di sini"));
                self.help("write `(lambda x: ...)`", "tulis `(lambda x: ...)`");
                return Err(Reported);
            }
            Some(Kw::Def) if !soft => {
                self.error(span, "functions inside an expression are written with `=>`", "fungsi di dalam ekspresi ditulis dengan `=>`");
                self.help("write `(x) => { ... }`, or define the function first and use its name", "tulis `(x) => { ... }`, atau definisikan fungsinya dulu lalu pakai namanya");
                return Err(Reported);
            }
            Some(Kw::If) if !soft => {
                self.error(span, "`if` cannot start an expression", "`if` (`jika`) tidak bisa mengawali ekspresi");
                self.help("write `a if condition else b`", "tulis `a jika syarat lainnya b`");
                return Err(Reported);
            }
            Some(Kw::Yield) if !self.ahead(1).first && (self.ahead(1).kw() == Some(Kw::From) || starts_value(self.ahead(1))) => {
                self.error(span, format!("`{text}` is a statement here, it has no value"), format!("`{text}` adalah pernyataan, tidak punya nilai"));
                self.help(
                    "a generator only sends values out; write `yield x` on a line of its own",
                    "generator hanya mengirim nilai keluar; tulis `hasilkan x` pada barisnya sendiri",
                );
                return Err(Reported);
            }
            Some(_) if !soft => return self.expected("an expression", "ekspresi"),
            _ => {}
        }
        if !self.ahead(1).first && matches!(self.ahead(1).kind, Tok::Word { kw: None, .. }) {
            match &*text {
                "new" => {
                    self.error(span, "objects are created without `new`", "objek dibuat tanpa `new`");
                    let class = self.word_text(start + 1);
                    self.help(format!("write `{class}(...)`"), format!("tulis `{class}(...)`"));
                    self.bump();
                    return self.primary();
                }
                "await" => {
                    self.error(span, format!("WeaR has no `{text}`"), format!("WeaR tidak mengenal `{text}`"));
                    return Err(Reported);
                }
                "typeof" => {
                    self.error(span, "WeaR has no `typeof`", "WeaR tidak mengenal `typeof`");
                    self.help("write `type(x)`", "tulis `type(x)`");
                    return Err(Reported);
                }
                _ => {}
            }
        }
        self.use_name(start);
        self.bump();
        lit(ExprKind::Name(self.canonical(&text)))
    }

    /// Adjacent string literals are one string.
    fn strings(&mut self) -> ExprKind {
        let mut parts: Vec<FPart> = vec![];
        let mut formatted = false;
        let add = |parts: &mut Vec<FPart>, s: &Rc<str>| {
            if let Some(FPart::Lit(last)) = parts.last_mut() {
                *last = format!("{last}{s}").into();
            } else {
                parts.push(FPart::Lit(s.clone()));
            }
        };
        loop {
            match self.tok().kind.clone() {
                Tok::Str(s) => {
                    self.bump();
                    add(&mut parts, &s);
                }
                Tok::FStr(pieces) => {
                    formatted = true;
                    self.bump();
                    for piece in pieces.iter() {
                        match piece {
                            FTok::Lit(s) => add(&mut parts, s),
                            FTok::Expr { tokens, spec } => {
                                let expr = self.embedded(tokens.clone());
                                parts.push(FPart::Expr { expr, spec: spec.clone() });
                            }
                        }
                    }
                }
                _ => break,
            }
            if self.broke() {
                break;
            }
        }
        if formatted {
            return ExprKind::FString(parts);
        }
        match parts.pop() {
            Some(FPart::Lit(s)) => ExprKind::Str(s),
            _ => ExprKind::Str("".into()),
        }
    }

    /// Parses the tokens of `{...}` in an f-string. Errors stay inside.
    fn embedded(&mut self, mut tokens: Vec<Token>) -> Expr {
        let at = Span { file: self.file, lo: tokens[0].lo, hi: tokens[0].hi };
        let dummy = Expr { kind: ExprKind::None, span: at };
        if self.enter().is_err() {
            return dummy;
        }
        let pairs = match_brackets(&mut tokens, self.file, &mut self.diags);
        let toks = std::mem::replace(&mut self.toks, tokens);
        let pairs = std::mem::replace(&mut self.pairs, pairs);
        let pos = std::mem::replace(&mut self.pos, 0);
        let nl = std::mem::replace(&mut self.nl, false);
        let n = self.toks.len();
        let layout = Layout { marks: vec![0; n], parent: vec![NONE; n], anchor: vec![NONE; n] };
        let layout = std::mem::replace(&mut self.layout, layout);
        let brace_end = self.brace_end;
        let place = self.place();
        // An empty `{}` was reported by the lexer.
        let result = if self.toks.len() == 1 { Err(Reported) } else { self.whole_expr() };
        self.restore(place);
        self.brace_end = brace_end;
        self.layout = layout;
        self.nl = nl;
        self.pos = pos;
        self.pairs = pairs;
        self.toks = toks;
        self.leave();
        result.unwrap_or(dummy)
    }

    /// `(a)`, `(a, b)`
    fn paren(&mut self) -> P<Expr> {
        let start = self.pos;
        let b = self.open()?;
        if self.pair(b.0) == Some(self.pos) {
            self.bump();
            return self.fail(self.span_from(start), "a tuple needs at least one element", "tuple memerlukan paling sedikit satu elemen");
        }
        let mut e = self.spread_or_expr()?;
        if self.at(Op::Eq) {
            self.assign_in_condition()?;
        }
        if self.at_kw(Kw::For) {
            let clauses = self.clauses()?;
            self.close(b, "", "")?;
            return Ok(Expr { kind: ExprKind::GenExp { elt: Box::new(e), clauses }, span: self.span_from(start) });
        }
        if self.at(Op::Comma) {
            let mut items = vec![e];
            while self.more(b.0) {
                items.push(self.spread_or_expr()?);
            }
            self.close(b, "`,` or ", "`,` atau ")?;
            return Ok(Expr { kind: ExprKind::Tuple(items), span: self.span_from(start) });
        }
        self.close(b, "", "")?;
        e.span = self.span_from(start);
        Ok(e)
    }

    /// At `=` inside a condition: explains it and skips the right side.
    pub(super) fn assign_in_condition(&mut self) -> P<()> {
        self.error(self.span(), "`=` assigns a value; it cannot be used inside an expression", "`=` memberi nilai; tidak bisa dipakai di dalam ekspresi");
        self.help("to compare, write `==`", "untuk membandingkan, tulis `==`");
        self.bump();
        self.expr().map(|_| ())
    }

    fn spread_or_expr(&mut self) -> P<Expr> {
        if self.at(Op::Star) || self.at(Op::StarStar) || self.at(Op::Ellipsis) {
            let text = self.word_text(self.pos);
            self.error(self.span(), format!("`{text}` cannot unpack values here"), format!("`{text}` tidak bisa membongkar nilai di sini"));
            self.help("join lists with `+`: `xs + [1, 2]`", "gabungkan list dengan `+`: `xs + [1, 2]`");
            return Err(Reported);
        }
        self.expr()
    }

    fn list(&mut self) -> P<ExprKind> {
        let b = self.open()?;
        let mut items = vec![];
        while self.pair(b.0) != Some(self.pos) {
            let e = self.spread_or_expr()?;
            if items.is_empty() && self.at_kw(Kw::For) {
                let clauses = self.clauses()?;
                self.close(b, "", "")?;
                return Ok(ExprKind::ListComp { elt: Box::new(e), clauses });
            }
            items.push(e);
            if !self.more(b.0) {
                break;
            }
        }
        self.close(b, "`,` or ", "`,` atau ")?;
        Ok(ExprKind::List(items))
    }

    fn dict_or_set(&mut self) -> P<ExprKind> {
        let b = self.open()?;
        if self.pair(b.0) == Some(self.pos) {
            self.close(b, "", "")?;
            return Ok(ExprKind::Dict(vec![]));
        }
        let first = self.spread_or_expr()?;
        if !self.at(Op::Colon) {
            if self.at_kw(Kw::For) {
                let clauses = self.clauses()?;
                self.close(b, "", "")?;
                return Ok(ExprKind::SetComp { elt: Box::new(first), clauses });
            }
            let mut items = vec![first];
            while self.more(b.0) {
                items.push(self.spread_or_expr()?);
            }
            self.close(b, "`,` or ", "`,` atau ")?;
            return Ok(ExprKind::Set(items));
        }
        self.bump();
        let value = self.expr()?;
        if self.at_kw(Kw::For) {
            let clauses = self.clauses()?;
            self.close(b, "", "")?;
            return Ok(ExprKind::DictComp { key: Box::new(first), value: Box::new(value), clauses });
        }
        let mut items = vec![(first, value)];
        while self.more(b.0) {
            let key = self.spread_or_expr()?;
            if !self.at(Op::Colon) {
                return self.expected("`:` between key and value", "`:` di antara kunci dan nilai");
            }
            self.bump();
            items.push((key, self.expr()?));
        }
        self.close(b, "`,` or ", "`,` atau ")?;
        Ok(ExprKind::Dict(items))
    }
}
