//! Expressions.

use super::*;
use crate::scan;
use crate::token::{FTok, Spec};

/// Binding strength of the binary operators.
mod level {
    pub const PIPE: u8 = 1;
    pub const COALESCE: u8 = 2;
    pub const OR: u8 = 3;
    pub const AND: u8 = 4;
    pub const NOT: u8 = 5;
    pub const COMPARE: u8 = 6;
    pub const BIT_OR: u8 = 7;
    pub const BIT_XOR: u8 = 8;
    pub const BIT_AND: u8 = 9;
    pub const SHIFT: u8 = 10;
    pub const ADD: u8 = 11;
    pub const MUL: u8 = 12;
}

#[derive(Clone, Copy)]
enum Infix {
    Coalesce,
    Or,
    And,
    Cmp(CmpOp),
    Bin(BinOp),
    /// `a @ b` is `a.__matmul__(b)`.
    MatMul,
    /// `a |> f(b)` is `f(a, b)`.
    Pipe,
}

/// `_`, which stands for the left side of a pipe.
fn is_place(e: &Expr) -> bool {
    matches!(&e.kind, ExprKind::Name(n) if &**n == "_")
}

/// `f(x)` of `await f(x)`, for so many times `await`.
fn behind_await(e: &mut Expr, times: usize) -> &mut Expr {
    if times == 0 || !matches!(e.kind, ExprKind::Await(_)) {
        return e;
    }
    let ExprKind::Await(inner) = &mut e.kind else { unreachable!() };
    behind_await(inner, times - 1)
}

/// The `_` at the start of `_.strip()[0]`
fn place_in_front(e: &mut Expr) -> Option<&mut Expr> {
    if is_place(e) {
        return Some(e);
    }
    match &mut e.kind {
        ExprKind::Attr { obj, .. } | ExprKind::Index { obj, .. } | ExprKind::Slice { obj, .. } => place_in_front(obj),
        ExprKind::Call { callee: e, .. } | ExprKind::Unwrap(e) | ExprKind::Await(e) => place_in_front(e),
        _ => None,
    }
}

/// Every `_` where the value of a pipe can go: in front, and the arguments of the last call.
fn places(e: &mut Expr) -> Vec<&mut Expr> {
    if !matches!(e.kind, ExprKind::Call { .. }) {
        return place_in_front(e).into_iter().collect();
    }
    let ExprKind::Call { callee, args } = &mut e.kind else { unreachable!() };
    let given = args.iter_mut().map(|a| match &mut a.value {
        Expr { kind: ExprKind::Star(e), .. } => &mut **e,
        e => e,
    });
    place_in_front(callee).into_iter().chain(given.filter(|e| is_place(e))).collect()
}

/// `class.literal(value)`: `b"..."` and `2j` are written with a type of the library.
fn library_literal(class: &str, value: Expr) -> ExprKind {
    let span = value.span;
    let owner = Expr { kind: ExprKind::Name(class.into()), span };
    let name = Ident { name: "literal".into(), span };
    let callee = Expr { kind: ExprKind::Attr { obj: Box::new(owner), name, optional: false }, span };
    ExprKind::Call { callee: Box::new(callee), args: vec![Arg { name: None, value }] }
}

/// True if an operand can start with this token.
pub(super) fn starts_operand(t: &Token) -> bool {
    match &t.kind {
        Tok::Int(_) | Tok::Float(_) | Tok::Imag(_) | Tok::Str(_) | Tok::FStr(_) | Tok::Bytes(_) | Tok::Bad => true,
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
        Tok::Int(_) | Tok::Float(_) | Tok::Imag(_) | Tok::Str(_) | Tok::FStr(_) | Tok::Bytes(_) => true,
        Tok::Word { kw, .. } => matches!(kw, None | Some(Kw::True | Kw::False | Kw::None | Kw::Lambda)),
        _ => false,
    }
}

/// The operand of a word that could also be a name: `await x`, `hasilkan x`. `div`, `dalam` ... may stand between two operands.
fn follows_word(t: &Token) -> bool {
    let infix = matches!(t.kw(), Some(Kw::In | Kw::Is | Kw::As | Kw::From | Kw::Div));
    starts_value(t) || (t.name().is_some() && !infix)
}

impl Parser<'_> {
    /// A complete expression that must fill all tokens (inside an f-string).
    pub(super) fn whole_expr(&mut self) -> P<Expr> {
        let n = self.toks.len();
        if n > 3 && self.pos == 0 && self.toks[n - 1].is_eof() && self.toks[n - 3].is(Op::Bang) {
            if let Some(w @ ("r" | "s" | "a")) = self.toks[n - 2].word().map(|w| &**w) {
                let call = if w == "s" { "str" } else { "repr" };
                let span = self.span_of(n - 3).to(self.span_of(n - 2));
                if w == "a" {
                    self.error(span, "`!a` conversions do not exist here", "konversi `!a` tidak ada di sini");
                    self.help("write `{repr(x)}`", "tulis `{repr(x)}`");
                    return Err(Reported);
                }
                // `{x or y!r}` is `{repr(x or y)}`: the conversion belongs to the whole expression.
                self.toks.drain(n - 3..n - 1);
                let value = self.whole_expr()?;
                let callee = Box::new(Expr { kind: ExprKind::Name(call.into()), span });
                let of = value.span;
                return Ok(Expr { kind: ExprKind::Call { callee, args: vec![Arg { name: None, value }] }, span: of });
            }
        }
        let e = self.expr_list()?;
        if self.tok().is_eof() {
            return Ok(e);
        }
        self.expected("the end of the expression", "akhir ekspresi")
    }

    /// One expression, or several with commas between them, which make a tuple.
    pub(super) fn expr_list(&mut self) -> P<Expr> {
        let start = self.pos;
        let first = self.starred(false)?;
        if !self.here(Op::Comma) {
            return self.not_starred(first);
        }
        let mut items = vec![first];
        while self.eat(Op::Comma) {
            // A comma at the end of a line continues on the next one.
            if self.list_ends() {
                break;
            }
            items.push(self.starred(false)?);
        }
        Ok(Expr { kind: ExprKind::Tuple(items), span: self.span_from(start) })
    }

    /// `*xs`, an expression, or with `named` also `name := value`.
    fn starred(&mut self, named: bool) -> P<Expr> {
        self.starred_with(named, |p| p.binary(level::BIT_OR))
    }

    /// Reads what follows a star with `operand`.
    fn starred_with(&mut self, named: bool, operand: fn(&mut Self) -> P<Expr>) -> P<Expr> {
        if self.at(Op::Ellipsis) || self.at(Op::StarStar) {
            let text = self.word_text(self.pos);
            self.error(self.span(), format!("`{text}` cannot unpack values here"), format!("`{text}` tidak bisa membongkar nilai di sini"));
            self.help(
                "the elements of a list are inserted with `[*xs, 1]`, those of a dict with `{**d, \"k\": 1}`",
                "isi list disisipkan dengan `[*xs, 1]`, isi dict dengan `{**d, \"k\": 1}`",
            );
            return Err(Reported);
        }
        if !self.at(Op::Star) {
            return if named { self.named_expr() } else { self.expr() };
        }
        let start = self.pos;
        self.mark(start, mark::UNARY);
        self.bump();
        let e = operand(self)?;
        Ok(Expr { kind: ExprKind::Star(Box::new(e)), span: self.span_from(start) })
    }

    /// `*xs` that stands alone.
    fn not_starred(&mut self, e: Expr) -> P<Expr> {
        if !matches!(e.kind, ExprKind::Star(_)) {
            return Ok(e);
        }
        self.error(e.span, "`*` unpacks values only inside a list, tuple, set or call", "`*` hanya membongkar nilai di dalam list, tuple, set, atau pemanggilan");
        self.help("write `[*xs]`", "tulis `[*xs]`");
        Err(Reported)
    }

    /// An expression or `name := value`.
    pub(super) fn named_expr(&mut self) -> P<Expr> {
        let start = self.pos;
        let e = self.expr()?;
        if !self.here(Op::ColonEq) {
            return Ok(e);
        }
        let ExprKind::Name(name) = &e.kind else {
            return self.fail(e.span, "only a plain name can stand before `:=`", "hanya nama biasa yang boleh berada sebelum `:=`");
        };
        let name = Ident { name: name.clone(), span: e.span };
        self.bind_target(&e);
        self.bump();
        let value = Box::new(self.expr()?);
        Ok(Expr { kind: ExprKind::Walrus { name, value }, span: self.span_from(start) })
    }

    /// After a comma outside brackets: nothing follows.
    pub(super) fn list_ends(&self) -> bool {
        let t = self.tok();
        t.is_eof()
            || t.op().is_some_and(|o| {
                o.is_closer() || matches!(o, Op::Semi | Op::Colon | Op::Eq)
            })
    }

    /// A word or a number with `,`, `:` or a closing bracket behind it: no operator has to be looked for.
    fn stands_alone(&self) -> bool {
        matches!(self.tok().kind, Tok::Word { kw: None, .. } | Tok::Int(_))
            && matches!(self.ahead(1).kind, Tok::Op(Op::Comma | Op::RParen | Op::RBracket | Op::RBrace | Op::Colon))
    }

    /// `lambda`, `a if c else b` and everything that binds tighter.
    pub(super) fn expr(&mut self) -> P<Expr> {
        self.enter()?;
        if self.stands_alone() {
            let e = self.primary()?;
            self.leave();
            return Ok(e);
        }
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
        let then = self.binary(level::PIPE)?;
        if !self.here_kw(Kw::If) {
            return Ok(then);
        }
        let at = self.bump_kw();
        let cond = self.binary(level::PIPE)?;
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
        // A line can start with `|>`: no statement does.
        if self.broke() && !self.at(Op::PipeTo) {
            return None;
        }
        let bin = |l, op| Some((l, Infix::Bin(op), 1));
        let cmp = |op, n| Some((level::COMPARE, Infix::Cmp(op), n));
        let t = self.tok();
        match &t.kind {
            Tok::Op(op) => match op {
                Op::PipeTo => Some((level::PIPE, Infix::Pipe, 1)),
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
                Op::SlashSlash => bin(level::MUL, BinOp::FloorDiv),
                Op::Percent => bin(level::MUL, BinOp::Mod),
                Op::At if !t.first => Some((level::MUL, Infix::MatMul, 1)),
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
            // "is not" in one word
            self.bump();
            if self.track {
                let t = &self.toks[i];
                self.uses.push(Use { lo: t.lo, hi: t.hi, kind: UseKind::IsNot });
            }
        } else {
            for _ in 0..n {
                self.bump_kw();
            }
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
            if let Infix::Pipe = op {
                lhs = self.piped(lhs, start, at)?;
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
                Infix::MatMul => {
                    let name = Ident { name: "__matmul__".into(), span: self.span_of(at) };
                    let callee = Expr { span: l.span, kind: ExprKind::Attr { obj: l, name, optional: false } };
                    ExprKind::Call { callee: Box::new(callee), args: vec![Arg { name: None, value: *r }] }
                }
                Infix::Cmp(_) | Infix::Pipe => return Err(Reported), // handled above
            };
            lhs = Expr { kind, span: self.span_from(start) };
        }
        Ok(lhs)
    }

    /// The call that `value |> ...` stands for; the operator is the token `at`.
    fn piped(&mut self, value: Expr, start: usize, at: usize) -> P<Expr> {
        let first = self.pos;
        let lambda = self.at_lambda();
        let mut to = if lambda { self.lambda()? } else { self.operand(level::PIPE + 1, at)? };
        let function = to.span;
        // In a chain over several lines every line stands for itself: an error names the one where it happens.
        let span = match self.toks[first].line {
            line if line == self.toks[start].line => self.span_from(start),
            line if line == self.toks[at].line => self.span_from(at),
            _ => function,
        };
        let awaits = self.toks[first..self.pos].iter().take_while(|t| t.kw() == Some(Kw::Await)).count();
        let target = behind_await(&mut to, awaits);
        // `(f(x))` is a value, and so a function that is to be called.
        let open = first + awaits;
        let closed = lambda || self.toks[open].is(Op::LParen) && self.pair(open) == Some(self.pos - 1);
        if !closed {
            if self.toks[first..self.pos].iter().any(|t| matches!(t.kind, Tok::FStr(_)) || t.word().is_some_and(|w| &**w == "_")) {
                self.one_place(target)?;
            }
            if let Some(place) = places(target).pop() {
                *place = value;
                to.span = span;
                if !matches!(to.kind, ExprKind::Call { .. }) {
                    self.no_targets.push(span);
                }
                return Ok(to);
            }
            if let ExprKind::Call { callee, args } = &mut target.kind {
                if args.first().is_some_and(|a| a.name.is_none()) {
                    self.piped.push(callee.span);
                }
                args.insert(0, Arg { name: None, value });
                to.span = span;
                return Ok(to);
            }
            if !matches!(target.kind, ExprKind::Name(_) | ExprKind::Attr { .. } | ExprKind::Index { .. } | ExprKind::Unwrap(_)) {
                self.error(function, "`|>` needs a function on its right side", "`|>` memerlukan fungsi di sisi kanannya");
                self.help(
                    "for example `xs |> sorted`, `x |> round(2)`, `x |> f(1, _)` or `x |> (v => v + 1)`",
                    "misalnya `xs |> urutkan`, `x |> round(2)`, `x |> f(1, _)` atau `x |> (v => v + 1)`",
                );
                return Err(Reported);
            }
        }
        let callee = Box::new(std::mem::replace(target, Expr { kind: ExprKind::None, span }));
        target.kind = ExprKind::Call { callee, args: vec![Arg { name: None, value }] };
        to.span = span;
        Ok(to)
    }

    /// Reports `_` in places where a pipe cannot put its value, and a second one.
    fn one_place(&mut self, target: &Expr) -> P<()> {
        let mut rest = target.clone();
        let mut found = places(&mut rest);
        let again = found.get(1).map(|e| e.span);
        let some = !found.is_empty();
        if let Some(e) = found.first_mut() {
            e.kind = ExprKind::None;
        }
        // Lambdas and comprehensions may have a `_` of their own.
        let elsewhere = || scan::unbound_in_expr(&[], &rest).into_iter().find(|(n, _)| &**n == "_").map(|n| n.1);
        let Some(at) = again.or_else(elsewhere) else { return Ok(()) };
        if some {
            self.error(at, "the value of `|>` can have only one place", "nilai dari `|>` hanya punya satu tempat");
            self.help("use a function: `x |> (v => f(v, v))`", "pakai fungsi: `x |> (v => f(v, v))`");
        } else {
            self.error(at, "`|>` cannot put its value here", "`|>` tidak bisa menaruh nilainya di sini");
            self.help(
                "`_` can be an argument of the last call, or stand in front of it; otherwise use a function: `x |> (v => f(v + 1))`",
                "`_` bisa menjadi argumen pemanggilan terakhir, atau berdiri di depannya; selain itu pakai fungsi: `x |> (v => f(v + 1))`",
            );
        }
        Err(Reported)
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
        let base = if self.at_await() { self.awaited()? } else { self.postfix()? };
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

    /// `await` in front of a value. The word is an ordinary name where it cannot mean that, and where the file
    /// has a function with this name.
    fn at_await(&self) -> bool {
        let (t, next) = (self.tok(), self.ahead(1));
        let Some(word) = t.word().filter(|_| t.kw() == Some(Kw::Await)) else { return false };
        if next.is_eof() || (self.nl && next.first) {
            return false;
        }
        if !matches!(next.op(), Some(Op::LParen | Op::LBracket)) {
            return follows_word(next);
        }
        let own = self.defs.contains(word) || self.params.contains(word);
        !own && (self.in_async || (&**word == "await" && next.is(Op::LParen)))
    }

    /// `await f(x)`
    fn awaited(&mut self) -> P<Expr> {
        let start = self.bump_kw();
        if !self.in_async {
            self.outside_async(self.span_of(start), &self.word_text(start));
        }
        self.enter()?;
        let e = if self.at_await() { self.awaited()? } else { self.postfix()? };
        self.leave();
        Ok(Expr { kind: ExprKind::Await(Box::new(e)), span: self.span_from(start) })
    }

    /// `what` stands where nothing can wait.
    pub(super) fn outside_async(&mut self, span: Span, what: &str) {
        self.error(span, format!("`{what}` works only inside `async def`"), format!("`{what}` hanya bisa dipakai di dalam `async def` (`asinkron fungsi`)"));
        if self.in_lambda {
            self.help("a lambda cannot wait: write an `async def` and use its name", "lambda tidak bisa menunggu: tulis `asinkron fungsi` dan pakai namanya");
        } else if self.in_func {
            self.help("write `async` before the `def` of this function", "tulis `asinkron` di depan `fungsi` yang memuatnya");
        } else {
            self.help(
                "put it into `async def main():` and start that with `asyncio.run(main())`",
                "letakkan di dalam `asinkron fungsi utama():` lalu mulai dengan `asyncio.run(utama())`",
            );
        }
    }

    /// Calls, indices, attributes and `!`.
    pub(super) fn postfix(&mut self) -> P<Expr> {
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
                    if matches!(e.kind, ExprKind::Int(_) | ExprKind::Float(_)) {
                        let all = self.src[self.toks[start].lo as usize..t.hi as usize].to_string();
                        self.error(self.span(), "a number has only one `.`", "angka hanya punya satu `.`");
                        self.help(format!("a version is a text: `\"{all}\"`"), format!("nomor versi adalah teks: `\"{all}\"`"));
                        return Err(Reported);
                    }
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
                    self.getter(&e, &args).unwrap_or(ExprKind::Call { callee: Box::new(e), args })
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
            if self.at(Op::StarStar) && self.ahead(1).word().is_some_and(|w| self.kwargs.iter().any(|k| k.name == *w)) {
                // Always empty.
                self.mark(self.pos, mark::UNARY);
                self.bump();
                self.bump();
                if !self.more(b.0) {
                    break;
                }
                continue;
            }
            if self.at(Op::StarStar) {
                // An argument with the name `**`.
                let name = Ident { name: "**".into(), span: self.span() };
                self.mark(self.pos, mark::UNARY);
                self.bump();
                args.push(Arg { name: Some(name), value: self.expr()? });
                if !self.more(b.0) {
                    break;
                }
                continue;
            }
            if self.at(Op::Ellipsis) {
                self.error(self.span(), "`...` does not unpack values", "`...` tidak membongkar nilai");
                self.help("write `*xs`", "tulis `*xs`");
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
                // Unlike in a list, `*` takes a whole expression here: `f(*xs or [0])`.
                let mut value = self.starred_with(true, Self::expr)?;
                let starred = matches!(value.kind, ExprKind::Star(_));
                if self.at_clauses() && !starred {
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
        // `bound=Callable[..., Any]`
        let of_types = matches!(&obj.kind, ExprKind::Name(n) if &**n == "Callable") || matches!(&obj.kind, ExprKind::Attr { name, .. } if &*name.name == "Callable");
        let part = |p: &mut Self| -> P<Option<Box<Expr>>> {
            if p.at(Op::Colon) || p.at(Op::Comma) || p.pair(b.0) == Some(p.pos) {
                return Ok(None);
            }
            if of_types && p.at(Op::Ellipsis) {
                p.bump();
                return Ok(Some(Box::new(Expr { kind: ExprKind::None, span: p.span_from(p.pos - 1) })));
            }
            Ok(Some(Box::new(p.named_expr()?)))
        };
        let at = self.pos;
        let first = part(self)?;
        let close = self.pair(b.0).unwrap_or(0);
        if self.at(Op::Comma) && self.pos + 2 == close && self.ahead(1).is(Op::Ellipsis) {
            if let (ExprKind::Name(n), Some(of)) = (&obj.kind, &first) {
                if matches!(&**n, "tuple" | "Tuple") {
                    // `Row = tuple[int, ...]`
                    self.pos = close;
                    self.close(b, "", "")?;
                    let obj = Box::new(Expr { kind: ExprKind::Name("__Tuple".into()), span: obj.span });
                    return Ok(ExprKind::Index { obj, index: of.clone() });
                }
            }
        }
        // `:b:c` behind the start
        let rest = |p: &mut Self| -> P<[Option<Box<Expr>>; 2]> {
            p.mark(p.pos, mark::SLICE);
            p.bump();
            let hi = part(p)?;
            let mut step = None;
            if p.at(Op::Colon) {
                p.mark(p.pos, mark::SLICE);
                p.bump();
                step = part(p)?;
            }
            Ok([hi, step])
        };
        // `m[1:3, 0]`: an object in the place of the slice
        let object = |lo: Option<Box<Expr>>, [hi, step]: [Option<Box<Expr>>; 2], span: Span| {
            let value = |x: Option<Box<Expr>>| Arg { name: None, value: x.map_or(Expr { kind: ExprKind::None, span }, |x| *x) };
            let callee = Box::new(Expr { kind: ExprKind::Name("__slice_of".into()), span });
            Box::new(Expr { kind: ExprKind::Call { callee, args: [lo, hi, step].map(value).into() }, span })
        };
        let mut index = match first {
            first if self.at(Op::Colon) => {
                let [hi, step] = rest(self)?;
                if !self.at(Op::Comma) {
                    self.close(b, "", "")?;
                    return Ok(ExprKind::Slice { obj, lo: first, hi, step });
                }
                object(first, [hi, step], self.span_from(at))
            }
            Some(first) => first,
            None => return self.expected("an index", "indeks"),
        };
        if self.at(Op::Comma) {
            let mut items = vec![*index];
            while self.more(b.0) {
                let at = self.pos;
                let item = part(self)?;
                items.push(match item {
                    item if self.at(Op::Colon) => {
                        let bounds = rest(self)?;
                        *object(item, bounds, self.span_from(at))
                    }
                    Some(x) => *x,
                    None => return self.expected("an index", "indeks"),
                });
            }
            index = Box::new(Expr { kind: ExprKind::Tuple(items), span: self.span_from(at) });
        }
        self.close(b, "", "")?;
        Ok(ExprKind::Index { obj, index })
    }

    /// `for` or `async for` of a comprehension stands here.
    fn at_clauses(&self) -> bool {
        self.at_kw(Kw::For) || self.at_async(Kw::For)
    }

    /// `for x in xs if c for ...` of a comprehension.
    fn clauses(&mut self) -> P<Vec<CompClause>> {
        let mut out = vec![];
        loop {
            if self.at_clauses() {
                let at = self.pos;
                let is_async = self.at_kw(Kw::Async);
                if is_async {
                    self.bump_kw();
                    if !self.in_async {
                        let words = format!("{} {}", self.word_text(at), self.word_text(self.pos));
                        self.outside_async(self.span_of(at).to(self.span()), &words);
                    }
                }
                self.bump_kw();
                let target = self.loop_target()?;
                self.expect_in()?;
                let mut iter = self.binary(level::PIPE)?;
                if is_async {
                    iter = Expr { span: iter.span, kind: ExprKind::AsyncIter(Box::new(iter)) };
                }
                out.push(CompClause::For { target, iter });
            } else if self.at_kw(Kw::If) && !out.is_empty() {
                self.bump_kw();
                let start = self.pos;
                let mut cond = self.binary(level::PIPE)?;
                if self.at(Op::ColonEq) {
                    self.pos = start;
                    cond = self.named_expr()?;
                }
                out.push(CompClause::If(cond));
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
            if matches!(first.kind, ExprKind::Star(_)) {
                return self.lone_star(first.span);
            }
            return Ok(first);
        }
        let mut items = vec![first];
        while self.eat(Op::Comma) {
            if self.at_kw(Kw::In) && !self.ahead(1).is(Op::Comma) {
                break;
            }
            items.push(self.loop_name()?);
        }
        self.one_star(&items)?;
        Ok(Expr { kind: ExprKind::Tuple(items), span: self.span_from(start) })
    }

    /// `*rest = xs`
    pub(super) fn lone_star<T>(&mut self, span: Span) -> P<T> {
        self.error(span, "`*` in front of a name needs other names beside it", "`*` di depan sebuah nama memerlukan nama lain di sampingnya");
        self.help("for example `first, *rest = xs`", "misalnya `awal, *sisa = xs`");
        Err(Reported)
    }

    /// Only one name of an unpacking can take the rest.
    pub(super) fn one_star(&mut self, items: &[Expr]) -> P<()> {
        let mut stars = items.iter().filter(|e| matches!(e.kind, ExprKind::Star(_)));
        if let (Some(_), Some(second)) = (stars.next(), stars.next()) {
            return self.fail(second.span, "only one name can have a `*`", "hanya satu nama yang boleh memakai `*`");
        }
        Ok(())
    }

    pub(super) fn loop_name(&mut self) -> P<Expr> {
        let start = self.pos;
        if self.tok().hard_kw() == Some(Kw::In) {
            return self.expected("a loop variable", "variabel perulangan");
        }
        if self.at(Op::Star) {
            self.mark(start, mark::UNARY);
            self.bump();
            let name = self.decl_name("a variable", "variabel")?;
            let name = Expr { kind: ExprKind::Name(name.name), span: name.span };
            return Ok(Expr { kind: ExprKind::Star(Box::new(name)), span: self.span_from(start) });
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
            self.one_star(&items)?;
            return match items.pop() {
                Some(e) if single && matches!(e.kind, ExprKind::Star(_)) => self.lone_star(e.span),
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
        let mut arrow = false;
        if self.tok().hard_kw() == Some(Kw::Lambda) {
            self.bump_kw();
            // Behind `*` or `*args`.
            let mut named = false;
            while !self.at(Op::Colon) {
                let (star, rest) = (self.at(Op::Star), self.at(Op::StarStar));
                if star || rest {
                    self.mark(self.pos, mark::UNARY);
                    self.bump();
                    if star && self.at(Op::Comma) && !named {
                        named = true;
                        self.bump();
                        continue;
                    }
                    let name = self.decl_name("a parameter", "parameter")?;
                    if star && named {
                        return self.fail(name.span, "only one parameter can have a `*`", "hanya satu parameter yang boleh memakai `*`");
                    }
                    let path = vec![Ident { name: if star { "list" } else { "dict" }.into(), span: name.span }];
                    let ty = Some(TypeExpr { kind: TypeExprKind::Name { path, args: vec![] }, span: name.span });
                    let default = rest.then(|| Expr { kind: ExprKind::Dict(vec![]), span: name.span });
                    params.push(Param { name, ty, default, star, named: rest, rest });
                    named = true;
                    if rest || !self.eat(Op::Comma) {
                        break;
                    }
                    continue;
                }
                let name = self.decl_name("a parameter", "parameter")?;
                let mut default = None;
                if self.here(Op::Eq) {
                    self.mark(self.pos, mark::TIGHT);
                    self.bump();
                    default = Some(self.expr()?);
                }
                params.push(Param { name, ty: None, default, star: false, named, rest: false });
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
                self.fixed_params(&params, "a lambda", "lambda");
            } else {
                let name = self.decl_name("a parameter", "parameter")?;
                params.push(Param { name, ty: None, default: None, star: false, named: false, rest: false });
            }
            self.expect(Op::FatArrow)?;
            arrow = true;
        }
        self.check_params(&params);
        let saved = (self.in_func, self.in_lambda, self.in_async, self.in_loop, self.in_handler);
        (self.in_func, self.in_lambda, self.in_async, self.in_loop, self.in_handler) = (true, true, false, false, false);
        // As in Python, `lambda x: {x: 1}` gives a dict. A block needs an arrow.
        let body = if arrow && self.at(Op::LBrace) && !self.brace_is_dict() {
            let at = self.pos;
            LambdaBody::Block(Rc::new(self.block(at)?))
        } else {
            LambdaBody::Expr(Box::new(self.lambda_value()?))
        };
        (self.in_func, self.in_lambda, self.in_async, self.in_loop, self.in_handler) = saved;
        Ok(Expr { kind: ExprKind::Lambda { params, body }, span: self.span_from(start) })
    }

    /// `{` after `=>` starts a block, unless what follows can only be a dict.
    fn brace_is_dict(&self) -> bool {
        matches!(self.ahead(1).kind, Tok::Str(_) | Tok::FStr(_) | Tok::Bytes(_) | Tok::Int(_) | Tok::Float(_) | Tok::Imag(_)) && self.ahead(2).is(Op::Colon)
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
        let kind = match self.tok().kind {
            Tok::Int(v) => {
                self.bump();
                ExprKind::Int(v)
            }
            Tok::Float(v) => {
                self.bump();
                ExprKind::Float(v)
            }
            Tok::Imag(v) => {
                self.bump();
                let value = Expr { kind: ExprKind::Float(v), span: self.span_from(start) };
                library_literal("__Imag", value)
            }
            Tok::Bad => {
                self.bump();
                ExprKind::None // reported by the lexer
            }
            Tok::Str(_) | Tok::FStr(_) => self.strings(),
            Tok::Bytes(_) => self.bytes(),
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

    /// `x = yield v`: also gives the value that the caller sends in.
    fn yield_value(&mut self, span: Span) -> P<Expr> {
        let start = self.bump_kw();
        if !self.in_func && self.resumed.is_none() {
            self.error(span, "`yield` outside a function", "`yield` (`hasilkan`) di luar fungsi");
        }
        let next = self.ahead(1);
        let source = !next.first && starts_operand(next) && !next.is(Op::Minus) && !next.is(Op::Plus);
        let (name, value) = if !self.at_end() && self.here_kw(Kw::From) && (source || self.tok().hard_kw().is_some()) {
            self.bump_kw();
            (YIELD_FROM, Some(self.expr()?))
        } else if self.at_end() || !starts_operand(self.tok()) {
            (YIELD, None)
        } else {
            (YIELD, Some(self.expr_list()?))
        };
        let callee = Box::new(Expr { kind: ExprKind::Name(name.into()), span });
        let args = value.into_iter().map(|value| Arg { name: None, value }).collect();
        Ok(Expr { kind: ExprKind::Call { callee, args }, span: self.span_from(start) })
    }

    fn word_operand(&mut self, text: Name, kw: Option<Kw>, soft: bool) -> P<Expr> {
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
                return lit(ExprKind::Name(self.own_name));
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
            // `hasilkan` may also be the name of a variable or function.
            Some(Kw::Yield)
                if (&*text == "yield" && self.in_func || !self.ahead(1).first && (self.ahead(1).kw() == Some(Kw::From) || follows_word(self.ahead(1))))
                    && !self.element_assigned(self.pos + 1) =>
            {
                return self.yield_value(span);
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
        if self.kwargs.iter().any(|k| *k.name == *text) {
            // `kwargs` is `dict[str, int]()`.
            let e = |kind: ExprKind| Expr { kind, span };
            let of = e(ExprKind::Tuple(["str", "int"].map(|t| e(ExprKind::Name(t.into()))).into()));
            let ty = e(ExprKind::Index { obj: Box::new(e(ExprKind::Name("dict".into()))), index: Box::new(of) });
            return lit(ExprKind::Call { callee: Box::new(ty), args: vec![] });
        }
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
                            FTok::Expr { tokens, spec, .. } => parts.push(self.formatted(tokens, spec)),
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

    /// `b"..."` is the call `__Octets.literal("...")`. Adjacent literals are one.
    fn bytes(&mut self) -> ExprKind {
        let start = self.pos;
        let mut text = String::new();
        while let Tok::Bytes(s) = self.tok().kind.clone() {
            self.bump();
            text.push_str(&s);
            if self.broke() {
                break;
            }
        }
        if !self.broke() && matches!(self.tok().kind, Tok::Str(_) | Tok::FStr(_)) {
            self.error(self.span(), "bytes and text cannot be joined", "bytes dan teks tidak bisa digabung");
        }
        library_literal("__Octets", Expr { kind: ExprKind::Str(text.into()), span: self.span_from(start) })
    }

    /// `{expr:spec}` of an f-string.
    fn formatted(&mut self, tokens: &[Token], spec: &Spec) -> FPart {
        let expr = self.embedded(tokens.to_vec());
        let spec = match spec {
            Spec::None => None,
            Spec::Text(s) => Some(s.clone()),
            Spec::Parts(pieces) => {
                let parts = pieces.iter().map(|p| match p {
                    FTok::Lit(s) => FPart::Lit(s.clone()),
                    FTok::Expr { tokens, spec, .. } => self.formatted(tokens, spec),
                });
                let spec = Expr { kind: ExprKind::FString(parts.collect()), span: expr.span };
                return FPart::Computed { expr, spec };
            }
        };
        FPart::Expr { expr, spec }
    }

    /// Parses the tokens of `{...}` in an f-string. Errors stay inside.
    fn embedded(&mut self, tokens: Vec<Token>) -> Expr {
        let at = Span { file: self.file, lo: tokens[0].lo, hi: tokens[0].hi };
        let dummy = Expr { kind: ExprKind::None, span: at };
        if self.enter().is_err() {
            return dummy;
        }
        let result = self.with_tokens(tokens, |p| p.whole_expr());
        self.leave();
        result.unwrap_or(dummy)
    }

    /// Runs `f` on tokens that stand inside another token. Newlines do not matter there.
    /// Python's `itemgetter(1, 0)` is `lambda x: (x[1], x[0])`, `attrgetter("name")` is `lambda x: x.name` and
    /// `methodcaller("split", ",")` is `lambda x: x.split(",")`.
    fn getter(&self, callee: &Expr, args: &[Arg]) -> Option<ExprKind> {
        let last = match &callee.kind {
            ExprKind::Name(n) => n,
            ExprKind::Attr { name, optional: false, .. } => &name.name,
            _ => return None,
        };
        if !matches!(&**last, "itemgetter" | "attrgetter" | "methodcaller") || args.is_empty() {
            return None;
        }
        if !self.toks.iter().any(|t| t.word().is_some_and(|w| &**w == "operator")) {
            return None;
        }
        let span = callee.span;
        let param: Name = "__x".into();
        let var = || Expr { kind: ExprKind::Name(param.clone()), span };
        let attr = |of: Expr, name: &str| {
            let name = Ident { name: name.into(), span };
            Expr { kind: ExprKind::Attr { obj: Box::new(of), name, optional: false }, span }
        };
        let text = |a: &Arg| match &a.value.kind {
            ExprKind::Str(s) if a.name.is_none() => Some(s.clone()),
            _ => None,
        };
        let mut parts = match &**last {
            "itemgetter" => {
                let part = |a: &Arg| Expr { kind: ExprKind::Index { obj: Box::new(var()), index: Box::new(a.value.clone()) }, span };
                args.iter().map(part).collect::<Vec<_>>()
            }
            "attrgetter" => args.iter().map(|a| Some(text(a)?.split('.').fold(var(), attr))).collect::<Option<_>>()?,
            _ => {
                let callee = Box::new(attr(var(), &text(&args[0])?));
                vec![Expr { kind: ExprKind::Call { callee, args: args[1..].to_vec() }, span }]
            }
        };
        let body = if parts.len() == 1 { parts.pop()? } else { Expr { kind: ExprKind::Tuple(parts), span } };
        let param = Param { name: Ident { name: param.clone(), span }, ty: None, default: None, star: false, named: false, rest: false };
        Some(ExprKind::Lambda { params: vec![param], body: LambdaBody::Expr(Box::new(body)) })
    }

    pub(super) fn with_tokens<T>(&mut self, mut tokens: Vec<Token>, f: impl FnOnce(&mut Self) -> P<T>) -> P<T> {
        let pairs = match_brackets(&mut tokens, self.file, &mut self.diags);
        func_names(&mut tokens, &pairs);
        let toks = std::mem::replace(&mut self.toks, tokens);
        let pairs = std::mem::replace(&mut self.pairs, pairs);
        let pos = std::mem::replace(&mut self.pos, 0);
        let nl = std::mem::replace(&mut self.nl, false);
        // The formatter leaves f-strings alone.
        let layout = std::mem::take(&mut self.layout);
        let brace_end = self.brace_end;
        let place = self.place();
        // An empty `{}` was reported by the lexer.
        let result = if self.toks.len() == 1 { Err(Reported) } else { f(self) };
        self.restore(place);
        self.brace_end = brace_end;
        self.layout = layout;
        self.nl = nl;
        self.pos = pos;
        self.pairs = pairs;
        self.toks = toks;
        result
    }

    /// `(a)`, `(a, b)`
    fn paren(&mut self) -> P<Expr> {
        let start = self.pos;
        let b = self.open()?;
        if self.pair(b.0) == Some(self.pos) {
            self.close(b, "", "")?;
            return Ok(Expr { kind: ExprKind::Tuple(vec![]), span: self.span_from(start) });
        }
        let e = self.starred(true)?;
        if self.at(Op::Eq) {
            self.assign_in_condition()?;
        }
        if self.at_clauses() {
            let clauses = self.clauses()?;
            self.close(b, "", "")?;
            return Ok(Expr { kind: ExprKind::GenExp { elt: Box::new(e), clauses }, span: self.span_from(start) });
        }
        if self.at(Op::Comma) {
            let mut items = vec![e];
            while self.more(b.0) {
                items.push(self.starred(true)?);
            }
            self.close(b, "`,` or ", "`,` atau ")?;
            return Ok(Expr { kind: ExprKind::Tuple(items), span: self.span_from(start) });
        }
        self.close(b, "", "")?;
        let mut e = self.not_starred(e)?;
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

    /// `[*x for x in xs]`
    fn plain_element(&mut self, e: &Expr) -> P<()> {
        if !matches!(e.kind, ExprKind::Star(_)) {
            return Ok(());
        }
        self.error(e.span, "a comprehension makes one element per round", "komprehensi membuat satu elemen per putaran");
        self.help("add a second `for`: `[x for xs in lists for x in xs]`", "tambahkan `for` kedua: `[x untuk xs dalam semua untuk x dalam xs]`");
        Err(Reported)
    }

    fn list(&mut self) -> P<ExprKind> {
        let b = self.open()?;
        let mut items = vec![];
        while self.pair(b.0) != Some(self.pos) {
            let e = self.starred(true)?;
            if items.is_empty() && self.at_clauses() {
                self.plain_element(&e)?;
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
        if self.at(Op::StarStar) {
            let first = self.dict_entry()?;
            return self.dict_rest(b, first);
        }
        let first = self.starred(true)?;
        if !self.at(Op::Colon) {
            if self.at_clauses() {
                self.plain_element(&first)?;
                let clauses = self.clauses()?;
                self.close(b, "", "")?;
                return Ok(ExprKind::SetComp { elt: Box::new(first), clauses });
            }
            let mut items = vec![first];
            while self.more(b.0) {
                items.push(self.starred(true)?);
            }
            self.close(b, "`,` or ", "`,` atau ")?;
            return Ok(ExprKind::Set(items));
        }
        self.bump();
        let value = self.expr()?;
        if self.at_clauses() {
            let clauses = self.clauses()?;
            self.close(b, "", "")?;
            return Ok(ExprKind::DictComp { key: Box::new(first), value: Box::new(value), clauses });
        }
        self.dict_rest(b, (Some(first), value))
    }

    /// Further entries of a dict and the closing brace.
    fn dict_rest(&mut self, b: (usize, bool), first: (Option<Expr>, Expr)) -> P<ExprKind> {
        let mut items = vec![first];
        while self.more(b.0) {
            items.push(self.dict_entry()?);
        }
        self.close(b, "`,` or ", "`,` atau ")?;
        Ok(ExprKind::Dict(items))
    }

    /// `key: value` or `**dict`
    fn dict_entry(&mut self) -> P<(Option<Expr>, Expr)> {
        if self.at(Op::StarStar) {
            self.mark(self.pos, mark::UNARY);
            self.bump();
            return Ok((None, self.binary(level::BIT_OR)?));
        }
        let key = self.expr()?;
        if !self.at(Op::Colon) {
            return self.expected("`:` between key and value", "`:` di antara kunci dan nilai");
        }
        self.bump();
        Ok((Some(key), self.expr()?))
    }
}
