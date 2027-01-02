//! What `wear test` tells about an `assert` that fails: the condition as it stands in the program, and the values that it
//! compares.
//!
//! The values are kept in variables of the statement, which are made in the order in which the program makes the values
//! and go away with the statement. So the program does the same as without `wear test`. The error has only the text that
//! the program gives it, in case the program looks at it; the explanation stands beside it.

use super::exprs::*;
use super::*;
use wear_syntax::ast::{CmpOp, Expr, ExprKind};
use wear_syntax::dialect::Words;
use wear_syntax::lexer::lex_range;

#[derive(Default)]
pub(super) struct Watch<'a> {
    /// The operands of the comparison.
    parts: Vec<Part<'a>>,
    /// Makes the values.
    before: TBlock,
    /// The operands by their place, and what the report shows for them.
    seen: Vec<(usize, TExpr)>,
    /// One of the operands is made in the comparison itself: so are those behind it.
    late: bool,
}

struct Part<'a> {
    whole: &'a Expr,
    /// `x` in `type(x)`, else the whole.
    value: &'a Expr,
}

/// The text of the program shows the value already.
fn is_plain(e: &Expr) -> bool {
    match &e.kind {
        ExprKind::Int(_) | ExprKind::Float(_) | ExprKind::Str(_) | ExprKind::Bool(_) | ExprKind::None | ExprKind::Lambda { .. } => true,
        ExprKind::Unary(_, x) | ExprKind::Star(x) => is_plain(x),
        ExprKind::List(xs) | ExprKind::Tuple(xs) | ExprKind::Set(xs) => xs.iter().all(is_plain),
        ExprKind::Dict(ps) => ps.iter().all(|(k, v)| k.as_ref().is_some_and(is_plain) && is_plain(v)),
        _ => false,
    }
}

/// Source code on one line, without comments. Texts stay as they are.
fn one_line(src: &str, span: Span) -> String {
    let (lo, hi) = (span.lo as usize, span.hi as usize);
    let Some(code) = src.get(lo..hi) else { return String::new() };
    if !code.contains(['\n', '#', '\t', '\\']) && !code.contains("  ") && !code.contains("//") {
        return code.to_string();
    }
    let mut out = String::new();
    let mut end = lo;
    for t in &lex_range(src, span.file, &Words::new(None), lo, hi).tokens {
        let (from, to) = (t.lo as usize, t.hi as usize);
        let (Some(gap), Some(token), false) = (src.get(end..from), src.get(from..to), t.is_eof()) else { break };
        let in_brackets = out.ends_with(['(', '[', '{']) || token.starts_with([')', ']', '}']);
        if !gap.is_empty() && !(in_brackets && gap.contains('\n')) {
            out.push(' ');
        }
        out.push_str(token);
        end = to;
    }
    out
}

impl<'a> Checker<'a> {
    /// `assert cond, msg`
    pub(super) fn assert_stmt(&mut self, cond: &'a Expr, msg: Option<&'a Expr>, span: Span) -> TBlock {
        if matches!(&cond.kind, ExprKind::Tuple(xs) if !xs.is_empty()) && !self.cxr().env.is_std {
            self.diag(
                Diag::warning(cond.span, "this `assert` never fails: a tuple that is not empty counts as true", "`pastikan` ini tidak pernah gagal: tupel yang berisi dianggap benar")
                    .help("remove the parentheses: `assert condition, \"message\"`", "hapus tanda kurungnya: `pastikan syarat, \"pesan\"`"),
            );
        }
        let tested = self.loaded.tested && !self.cxr().env.is_std;
        let watch = tested.then(|| self.watch_for(cond));
        let outer = std::mem::replace(&mut self.watch, watch);
        let start = tested.then(|| self.moment());
        let mut c = self.cond(cond);
        if let Some(start) = start.filter(|s| self.failed_since(s)) {
            // Perhaps the comparison has to see the operands themselves.
            self.go_back(&start);
            self.watch = Some(Watch::default());
            c = self.cond(cond);
        }
        let watch = std::mem::replace(&mut self.watch, outer);
        self.cx().flow = c.no;
        let text = match msg {
            Some(m) => {
                let x = self.value(m, None);
                self.to_str(x)
            }
            None => str_lit("", span),
        };
        let stop = |text: TExpr| TStmt { kind: TS::Expr(TExpr::new(TK::Stop(Stop::Assert, text.boxed()), NEVER, span)), span };
        let (mut out, fails) = match watch {
            Some(mut w) => {
                let before = std::mem::take(&mut w.before);
                let (mut fails, text) = self.explained(w, cond, text, msg.is_some(), span);
                fails.push(stop(text));
                (before, fails)
            }
            None => (vec![], vec![stop(text)]),
        };
        self.cx().flow = c.yes;
        if c.known == Some(false) && !matches!(cond.kind, ExprKind::Bool(_)) {
            // `assert isinstance(n, int)` in a call with a text: the rest may not fit.
            self.flow().dead = true;
            self.cx().quiet = true;
        }
        let test = TStmt { kind: TS::If(not(c.expr), fails, vec![]), span };
        if out.is_empty() {
            return vec![test];
        }
        out.push(test);
        vec![TStmt { kind: TS::Block(out), span }]
    }

    fn watch_for(&self, cond: &'a Expr) -> Watch<'a> {
        let mut e = cond;
        while let ExprKind::Not(x) = &e.kind {
            e = x;
        }
        let ExprKind::Compare(a, rest) = &e.kind else { return Watch::default() };
        let operands = std::iter::once(&**a).chain(rest.iter().map(|r| &r.1));
        Watch { parts: operands.map(|whole| Part { whole, value: self.type_of(whole).unwrap_or(whole) }).collect(), ..Watch::default() }
    }

    /// `x` is the value of `e`. If that is an operand of the comparison in an `assert`, it is kept for the report.
    pub(super) fn seen(&mut self, e: &Expr, x: TExpr) -> TExpr {
        let Some(i) = self.watched(e) else { return x };
        let late = self.watch.as_ref().is_some_and(|w| w.late);
        // What gives no value has nothing to keep.
        if late || matches!(x.ty, NEVER | UNIT) || matches!(x.kind, TK::Error | TK::Lambda(_)) || self.hope(&x).is_some() || self.is_mistake(&x) {
            return self.seen_there(i, x);
        }
        let (s, r) = self.temp("seen", x);
        if let Some(w) = &mut self.watch {
            w.before.push(s);
            w.seen.push((i, r.clone()));
        }
        r
    }

    /// The same where the comparison finds something out about the variable or field `x`, as `x is none` does.
    pub(super) fn seen_place(&mut self, e: &Expr, x: TExpr) -> TExpr {
        match self.watched(e) {
            Some(i) if self.can_read_again(&x) => self.seen_there(i, x),
            _ => self.seen(e, x),
        }
    }

    pub(super) fn seen_both(&mut self, op: CmpOp, a: (&'a Expr, TExpr), b: (&'a Expr, TExpr)) -> (TExpr, TExpr) {
        let ((a, mut x), (b, mut y)) = (a, b);
        if self.watched(a).or(self.watched(b)).is_some() {
            // What the program has found out about a place that may be none does not hold for a variable with its value.
            let optional = |s: &Self, x: &TExpr| matches!(s.t.get(x.ty), TyK::Optional(_)) && s.hope(x).is_some();
            if matches!(op, CmpOp::Lt | CmpOp::Le | CmpOp::Gt | CmpOp::Ge) && (optional(self, &x) || optional(self, &y)) {
                (x, y) = (self.hoped_value(x), self.hoped_value(y));
            }
            x = self.seen(a, x);
            y = self.seen(b, y);
        }
        (x, y)
    }

    fn watched(&self, e: &Expr) -> Option<usize> {
        let parts = &self.watch.as_ref()?.parts;
        parts.iter().position(|p| p.value.span == e.span && !is_plain(p.value))
    }

    fn can_read_again(&self, x: &TExpr) -> bool {
        x.is_simple() && !matches!(x.kind, TK::Func(_)) || self.read_path(x).is_some_and(|p| !p.has_call())
    }

    /// `x` stays where it is. The report can show a variable or a field.
    fn seen_there(&mut self, i: usize, x: TExpr) -> TExpr {
        let shown = self.can_read_again(&x).then(|| x.clone());
        if let Some(w) = &mut self.watch {
            w.late = true;
            w.seen.extend(shown.map(|x| (i, x)));
        }
        x
    }

    /// The statements in front of the end of the program, and its text.
    fn explained(&mut self, w: Watch<'a>, cond: &'a Expr, text: TExpr, has_text: bool, span: Span) -> (TBlock, TExpr) {
        let code = |c: &Self, e: &Expr| one_line(c.loaded.texts.get(&e.span.file).map_or("", |t| t), place(e));
        let mut parts = vec![str_lit(&code(self, cond), span)];
        for (i, x) in w.seen {
            let part = &w.parts[i];
            let name = match (w.parts.len(), i) {
                (2, 0) => "left: ".to_string(),
                (2, _) => "right:".to_string(),
                _ => code(self, part.whole) + ":",
            };
            parts.push(str_lit(&format!("\n  {name} "), span));
            let is_type = !std::ptr::eq(part.whole, part.value);
            parts.push(if is_type { self.type_text(x, span) } else { self.repr_of(x, span) });
        }
        let concat = |parts: Vec<TExpr>| TExpr::new(TK::Concat(parts), STR, span);
        let mut out = vec![];
        let text = self.hold(text, &mut out);
        let why = self.hold(concat(parts), &mut out);
        // Where something catches the error, the report still gets to know why it was raised.
        let raise = self.prelude_call("__raise_explained", vec![text.clone(), why.clone()], span);
        let raises = TExpr::new(TK::Raises(Stop::Assert), BOOL, span);
        out.push(TStmt { kind: TS::If(raises, vec![TStmt { kind: TS::Expr(raise), span }], vec![]), span });
        (out, if has_text { concat(vec![text, str_lit("\n  ", span), why]) } else { why })
    }
}

/// The place of an expression with all its parts. That of a pipe over several lines is only its last line.
fn place(e: &Expr) -> Span {
    let mut lo = e.span.lo;
    scan::each_child(e, &mut |c| lo = lo.min(place(c).lo));
    Span { lo, ..e.span }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn code_on_one_line() {
        let line = |src: &str| one_line(src, Span::new(Default::default(), 0, src.len()));
        assert_eq!(line("f(x) == 5"), "f(x) == 5");
        assert_eq!(line("join(a,   b) == \"a  b\""), "join(a, b) == \"a  b\"");
        assert_eq!(line("(f(x)  # the first\n    == 5)"), "(f(x) == 5)");
        assert_eq!(line("[\n    1,\n    2,\n] == xs"), "[1, 2,] == xs");
        assert_eq!(line("a // b == \\\n  c"), "a // b == c");
    }
}
