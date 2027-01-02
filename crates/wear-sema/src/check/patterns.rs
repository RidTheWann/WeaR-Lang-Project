//! `match`: patterns become tests and bindings, arms become a chain of `if`s. Missing and
//! unreachable cases are found with the usual matrix algorithm (Maranget, "Warnings for pattern
//! matching").

use super::calls::Av;
use super::exprs::*;
use super::spread::Piece;
use super::*;
use std::borrow::Cow;
use wear_ir::{BinOp, Builtin};
use wear_syntax::ast::{Arg, CmpOp, Expr, ExprKind, Ident, MatchArm, Pattern, PatternKind};

/// Rows of patterns that a search for missing or unreachable cases may copy (well under a second).
const MATCH_WORK: u32 = 2_000_000;

/// What a pattern covers, without its bindings.
#[derive(Clone, Debug)]
enum Pat {
    Any,
    Con(Con, Vec<Pat>),
    /// `[a, b]`, or `[a, *_, b]` with the patterns after the star.
    List(Vec<Pat>, Option<Vec<Pat>>),
    Or(Vec<Pat>),
}

impl Pat {
    /// The parts of a list pattern for lists of `n` elements, if it matches those.
    fn of_length(&self, n: usize) -> Option<Vec<Pat>> {
        match self {
            Pat::Any => Some(vec![Pat::Any; n]),
            Pat::List(ps, None) => (ps.len() == n).then(|| ps.clone()),
            Pat::List(first, Some(last)) => {
                let free = n.checked_sub(first.len() + last.len())?;
                Some([&first[..], &vec![Pat::Any; free], last].concat())
            }
            Pat::Con(..) | Pat::Or(_) => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
enum Con {
    /// Variant of an enum; false/true; none/some; the only constructor of tuples; for lists the
    /// number of elements, where the last one stands for all longer lists too.
    Index(usize),
    /// One of endlessly many values.
    Literal(String),
}

type Binds = Vec<(Ident, TExpr)>;

/// The parser writes `b"..."` as `__Octets.literal("...")`.
fn bytes_literal(e: &Expr) -> Option<&str> {
    let ExprKind::Call { callee, args } = &e.kind else { return None };
    match (&callee.kind, &args[..]) {
        (ExprKind::Attr { name, .. }, [Arg { value: Expr { kind: ExprKind::Str(s), .. }, .. }]) if &*name.name == "literal" => Some(s),
        _ => None,
    }
}

fn pattern_idents<'p>(p: &'p Pattern, out: &mut Vec<&'p Ident>) {
    match &p.kind {
        PatternKind::Name(n) | PatternKind::Rest(Some(n)) => out.push(n),
        PatternKind::Variant { args: Some(ps), .. } | PatternKind::Tuple(ps) | PatternKind::List(ps) | PatternKind::Or(ps) => {
            ps.iter().for_each(|p| pattern_idents(p, out))
        }
        PatternKind::Field(_, p) => pattern_idents(p, out),
        PatternKind::As(p, n) => {
            pattern_idents(p, out);
            out.push(n);
        }
        PatternKind::Dict(kvs) => kvs.iter().for_each(|(_, p)| pattern_idents(p, out)),
        _ => {}
    }
}

impl<'a> Checker<'a> {
    pub fn match_stmt(&mut self, subject: &'a ast::Expr, arms: &'a [MatchArm], span: Span) -> TBlock {
        let x = self.value(subject, None);
        let path = self.path_of(&x);
        let ty = self.concrete(x.ty);
        if matches!(self.t.kind_ref(ty), TyK::Var(_)) {
            self.unknown_type(&x);
        }
        let failed = matches!(self.t.kind_ref(ty), TyK::Var(_) | TyK::Error | TyK::Never);
        let ty = if failed { ERROR } else { ty };
        let mut out = vec![];
        let v = if x.is_literal() {
            TExpr { ty, ..x }
        } else {
            let (st, r) = self.temp("m", TExpr { ty, ..x });
            out.push(st);
            r
        };
        let inner = match self.t.get(ty) {
            TyK::Optional(t) => Some(t),
            _ => None,
        };
        let mut rows: Vec<Vec<Pat>> = vec![];
        let mut chain: Vec<(TBlock, TExpr, TBlock)> = vec![];
        let mut fall = std::mem::take(self.flow());
        let mut end = Flow { dead: true, ..Flow::default() };
        let mut complete = false;
        // After a mistake in a pattern nobody knows what the cases cover.
        let mut doubtful = false;
        // All cases of one `match` share the work, so that its cost does not grow with their square.
        let (mut lint, mut probe) = (MATCH_WORK, MATCH_WORK);
        let least = self.constructors(ty, std::iter::empty()).map_or(0, |c| c.len());
        let open = self.is_open(ty) || inner.is_some_and(|t| self.is_open(t));
        for arm in arms {
            if open && complete {
                break;
            }
            // `case str():` when this instance of the function has an int.
            let patterns: Vec<&Pattern> = arm.patterns.iter().filter(|p| !open || failed || !self.never_matches(p, ty)).collect();
            if patterns.is_empty() {
                continue;
            }
            self.cx().flow = fall.clone();
            self.frame().scopes.push(HashMap::default());
            let mut alts: Vec<(TExpr, Binds, Pat)> = vec![];
            for p in patterns {
                let mut binds = vec![];
                let before = self.mistakes();
                let (test, pat) = self.pattern(p, v.clone(), true, &mut binds);
                let wrong = self.mistakes() > before;
                doubtful |= wrong;
                let mut seen: HashSet<Name> = HashSet::default();
                for (n, _) in &binds {
                    if !seen.insert(n.name.clone()) {
                        let n = n.clone();
                        self.err(n.span, format!("`{}` occurs twice in this pattern", n.name), format!("`{}` muncul dua kali di pola ini", n.name));
                    }
                }
                if !failed && !wrong && !open && !self.useful(&rows, std::slice::from_ref(&pat), &[ty], &mut lint) && !self.cxr().env.is_std {
                    self.diag(Diag::warning(
                        p.span,
                        "this case can never be reached: earlier cases cover it",
                        "kasus ini tidak pernah tercapai: sudah dicakup kasus sebelumnya",
                    ));
                }
                if arm.guard.is_none() && !wrong {
                    rows.push(vec![pat.clone()]);
                }
                alts.push((test, binds, pat));
            }
            if let (Some(p), Some(t)) = (&path, inner) {
                if alts.iter().all(|a| matches!(a.2, Pat::Con(Con::Index(1), _))) {
                    self.set_narrow(p.clone(), t);
                }
            }
            if let (Some(p), [(test, _, pat)]) = (&path, &alts[..]) {
                if let Some(c) = Self::tested_class(test) {
                    self.set_narrow(p.clone(), c);
                } else if let (Some(ts), Pat::Con(Con::Index(i), _)) = (self.outcome_parts(ty), pat) {
                    self.set_narrow(p.clone(), ts[*i]);
                }
            }
            let (pre, test, mut body) = self.bind_arm(alts, arm);
            let mut test = test;
            if let Some(g) = &arm.guard {
                let c = self.cond(g);
                fall = fall.join(c.no);
                self.cx().flow = c.yes;
                test = and(test, c.expr);
            }
            body.extend(self.block(&arm.body));
            self.frame().scopes.pop();
            let after = std::mem::take(self.flow());
            end = end.join(after);
            if complete {
                continue;
            }
            chain.push((pre, test, body));
            let enough = rows.len() >= least || rows.iter().any(|r| matches!(r[0], Pat::Any | Pat::Or(_)));
            complete = enough && !failed && self.covers_all(&rows, ty, &mut probe);
            // From here on the subject is known to be there.
            if let (Some(p), Some(t)) = (&path, inner) {
                if rows.iter().any(|r| matches!(r[0], Pat::Con(Con::Index(0), _))) {
                    self.cx().flow = fall;
                    self.set_narrow(p.clone(), t);
                    fall = std::mem::take(self.flow());
                }
            }
        }
        if probe == 0 {
            complete = complete || !failed && self.covers_all(&rows, ty, &mut { MATCH_WORK });
        }
        let reported = !complete && !failed && (doubtful || self.report_missing(&rows, ty, span));
        self.cx().flow = if complete || reported { end } else { end.join(fall) };
        let mut rest: TBlock = vec![];
        let n = chain.len();
        for (i, (pre, test, body)) in chain.into_iter().enumerate().rev() {
            let mut b = pre;
            if complete && i + 1 == n {
                // Nothing else is possible any more.
                if !super::calls::is_pure(&test) {
                    b.push(TStmt { kind: TS::Expr(test), span });
                }
                b.extend(body);
            } else {
                b.push(TStmt { kind: TS::If(test, body, rest), span });
            }
            rest = b;
        }
        out.extend(rest);
        vec![TStmt { kind: TS::Block(out), span }]
    }

    /// The same code serves values of several types: the function has parameters without a type, or
    /// `ty` stands for a `T`.
    fn is_open(&self, ty: Ty) -> bool {
        let inst = &self.insts[self.cxr().inst.ix()];
        let untyped = matches!(inst.kind, InstKind::Fn(f) if self.d.func(f).params().iter().any(|p| p.ty.is_none()));
        untyped || inst.generics.iter().any(|g| g.1 == ty)
    }

    /// The pattern asks for another kind of value than `ty`.
    fn never_matches(&mut self, p: &Pattern, ty: Ty) -> bool {
        let ty = self.concrete(ty);
        let is_none = matches!(&p.kind, PatternKind::Literal(e) if matches!(e.kind, ExprKind::None));
        let kind = self.t.get(ty);
        match &p.kind {
            _ if matches!(kind, TyK::Var(_) | TyK::Error) || self.has_kinds(ty) || self.outcome_parts(ty).is_some() => return false,
            PatternKind::Wildcard | PatternKind::Rest(_) => return false,
            PatternKind::Name(n) if !self.names_case(n, ty) => return false,
            PatternKind::As(p, _) | PatternKind::Field(_, p) => return self.never_matches(p, ty),
            PatternKind::Or(ps) => return ps.iter().all(|p| self.never_matches(p, ty)),
            PatternKind::Variant { path, value: Some(_), .. } if self.names_value(path, ty) => return false,
            _ => {}
        }
        match (&p.kind, kind) {
            (_, TyK::Optional(t)) => !is_none && self.never_matches(p, t),
            (_, TyK::NoneT) => !is_none,
            (PatternKind::Literal(_), _) if is_none => true,
            (PatternKind::Literal(e), _) => !self.may_equal(e, ty),
            (PatternKind::List(ps) | PatternKind::Tuple(ps), TyK::Tuple(ts)) => {
                let star = ps.iter().position(|p| matches!(p.kind, PatternKind::Rest(_)));
                let (front, back) = ps.split_at(star.unwrap_or(ps.len()));
                let back = back.get(1..).unwrap_or_default();
                let need = front.len() + back.len();
                ts.len() < need
                    || star.is_none() && ts.len() != need
                    || front.iter().zip(&ts[..]).chain(back.iter().zip(&ts[ts.len() - back.len()..])).any(|(p, t)| self.never_matches(p, *t))
            }
            (PatternKind::List(ps) | PatternKind::Tuple(ps), _) if self.is_named_tuple(ty) => {
                ps.iter().any(|p| matches!(p.kind, PatternKind::Rest(_))) || ps.len() != self.fields(ty).len()
            }
            (PatternKind::List(ps) | PatternKind::Tuple(ps), k) => {
                let elem = if let TyK::List(t) = k { Some(t) } else { self.long_tuple(ty) };
                elem.is_none_or(|t| ps.iter().any(|p| self.never_matches(p, t)))
            }
            (PatternKind::Dict(kvs), TyK::Dict(k, t)) => {
                kvs.iter().any(|(e, p)| !matches!(p.kind, PatternKind::Rest(_)) && (!self.may_equal(e, k) || self.never_matches(p, t)))
            }
            (PatternKind::Dict(_), _) => true,
            (PatternKind::Variant { path, args, .. }, k) => {
                if let [n] = &path[..] {
                    if let Some(is) = self.is_basic(&n.name, ty) {
                        return !is || matches!(args.as_deref(), Some([q]) if self.never_matches(q, ty));
                    }
                }
                let module = self.cxr().env.module;
                // `Shape.CIRCLE` belongs to `Shape`.
                let class = self.d.lookup_path(module, path);
                let class = match path.split_last() {
                    Some((_, rest)) if class.is_none() && !rest.is_empty() => self.d.lookup_path(module, rest),
                    _ => class,
                };
                let asked = class.and_then(|e| e.ty);
                let TyK::Nom(d, _) = k else { return asked.is_some() };
                asked.is_some_and(|a| {
                    !self.d.is_a(a, d) && !self.d.is_a(d, a) && self.d.below_both(a, d).is_empty()
                })
            }
            _ => false,
        }
    }

    /// The literal `e` is of a kind that a value of type `ty` can be equal to.
    fn may_equal(&mut self, e: &ast::Expr, ty: Ty) -> bool {
        let ty = if self.is_plain_enum(ty) {
            if self.find_method(ty, "__int__", Some(0)).is_some() { INT } else { STR }
        } else {
            ty
        };
        match (&e.kind, self.t.get(ty)) {
            (ExprKind::Str(_), k) => k == TyK::Str,
            (ExprKind::Bool(_), k) => k == TyK::Bool,
            (ExprKind::Int(n), TyK::Bool) => matches!(n, 0 | 1),
            (_, k) => matches!(k, TyK::Int(_) | TyK::Float(_)),
        }
    }

    /// `str` in `case str(s)`: is a value of type `ty` one? None if the name means something else.
    fn is_basic(&mut self, name: &str, ty: Ty) -> Option<bool> {
        let kind = self.t.get(ty);
        Some(match name {
            "str" | "teks" => kind == TyK::Str || self.is_plain_enum(ty) && self.find_method(ty, "__int__", Some(0)).is_none(),
            "int" | "bulat" => {
                matches!(kind, TyK::Int(_) | TyK::Bool) || self.is_plain_enum(ty) && self.find_method(ty, "__int__", Some(0)).is_some()
            }
            "float" | "desimal" => matches!(kind, TyK::Float(_)),
            "bool" => kind == TyK::Bool,
            "list" | "daftar" => matches!(kind, TyK::List(_)),
            "dict" | "kamus" => matches!(kind, TyK::Dict(..)),
            "set" | "himpunan" => matches!(kind, TyK::Set(_)),
            "tuple" => matches!(kind, TyK::Tuple(_)) || self.long_tuple(ty).is_some() || self.is_named_tuple(ty),
            _ => return None,
        })
    }

    fn tested_class(test: &TExpr) -> Option<Ty> {
        match &test.kind {
            TK::IsInstance(_, c) => Some(*c),
            TK::And(_, b) => Self::tested_class(b),
            _ => None,
        }
    }

    /// Declares the variables of an arm. Returns statements to run before the test, the test, and
    /// the start of the body.
    fn bind_arm(&mut self, alts: Vec<(TExpr, Binds, Pat)>, arm: &'a MatchArm) -> (TBlock, TExpr, TBlock) {
        let span = arm.span;
        let let_ = |v: VarId, e: Option<TExpr>| TStmt { kind: TS::Let(v, e), span };
        let first: Vec<Ident> = alts[0].1.iter().map(|b| b.0.clone()).collect();
        for (_, binds, _) in &alts[1..] {
            let lost = first.iter().find(|n| !binds.iter().any(|b| b.0.name == n.name));
            let new = binds.iter().map(|b| &b.0).find(|b| !first.iter().any(|n| n.name == b.name));
            if let Some(n) = lost.or(new).cloned() {
                self.err(
                    n.span,
                    format!("every alternative must bind `{}`", n.name),
                    format!("setiap alternatif harus mengikat `{}`", n.name),
                );
            }
        }
        if alts.len() == 1 && arm.guard.is_none() {
            let (test, binds, _) = alts.into_iter().next().unwrap_or((TExpr::error(span), vec![], Pat::Any));
            let mut body = vec![];
            for (n, value) in binds {
                let v = self.declare(&n.name, value.ty, n.span, VarKind::Block);
                self.flow().set_var(v);
                body.push(let_(v, Some(value)));
            }
            return (vec![], test, body);
        }
        // The variables are filled in as part of the test.
        let mut pre = vec![];
        let mut vars: HashMap<Name, VarId> = HashMap::default();
        let mut out: Option<TExpr> = None;
        for (test, binds, _) in alts {
            let mut fill = vec![];
            for (n, value) in binds {
                let v = match vars.get(&n.name) {
                    Some(v) => *v,
                    None => {
                        let v = self.declare(&n.name, value.ty, n.span, VarKind::Block);
                        self.flow().set_var(v);
                        vars.insert(n.name.clone(), v);
                        pre.push(let_(v, None));
                        v
                    }
                };
                let ty = self.var_ty(v);
                let value = self.coerce(value, ty, &Why::Assign(n.name.to_string()));
                fill.push(TStmt { kind: TS::Assign(TExpr::new(TK::Var(v), ty, n.span), value), span });
            }
            let one = if fill.is_empty() { test } else { and(test, block(fill, boolean(true, span))) };
            out = Some(match out {
                Some(o) => or(o, one),
                None => one,
            });
        }
        (pre, out.unwrap_or(TExpr::error(span)), vec![])
    }

    /// Declares the names of a wrong pattern, so that its body causes no further errors.
    fn bad_pattern(&mut self, p: &Pattern, binds: &mut Binds) -> (TExpr, Pat) {
        let mut names = vec![];
        pattern_idents(p, &mut names);
        for n in names {
            binds.push((n.clone(), TExpr::error(n.span)));
        }
        (TExpr { ty: BOOL, ..TExpr::error(p.span) }, Pat::Any)
    }

    /// Patterns for the plain data in a `Json`: `case {"id": n}`, `case [a, b]`, `case str(s)`, `case 1`.
    fn kind_pattern(&mut self, p: &'a Pattern, v: &TExpr, ty: Ty, binds: &mut Binds) -> Option<(TExpr, Pat)> {
        let span = p.span;
        if !self.has_kinds(ty) {
            // `case str(s)` for a value that is a text
            let PatternKind::Variant { path, args, .. } = &p.kind else { return None };
            let [n] = &path[..] else { return None };
            if self.is_basic(&n.name, ty) != Some(true) {
                return None;
            }
            return match args.as_deref() {
                None | Some([]) => Some((boolean(true, span), Pat::Any)),
                Some([q]) => Some(self.pattern(q, v.clone(), false, binds)),
                _ => None,
            };
        }
        if let PatternKind::Variant { path, .. } = &p.kind {
            if let Some(r) = self.thing_pattern(p, path, v, binds) {
                return Some(r);
            }
        }
        let method = |s: &mut Self, name: &str| s.method_call_typed(v.clone(), name, vec![], span);
        let (test, more) = match &p.kind {
            PatternKind::Literal(e) if matches!(e.kind, ExprKind::None) => (method(self, "__is_none__"), None),
            // `case True:` does not take the number 1, although they are equal.
            PatternKind::Literal(Expr { kind: ExprKind::Bool(b), .. }) => {
                let is = self.is_kind(v.clone(), "bool", span);
                let x = method(self, "as_bool");
                (and(is, if *b { x } else { not(x) }), None)
            }
            PatternKind::Literal(e) => {
                let x = self.value(e, None);
                let x = self.coerce(x, ty, &Why::Value);
                (self.cmp_typed(CmpOp::Eq, v.clone(), x, span), None)
            }
            PatternKind::Dict(_) => (self.is_kind(v.clone(), "dict", span), Some((p, "as_dict"))),
            PatternKind::List(_) | PatternKind::Tuple(_) => (self.is_kind(v.clone(), "sequence", span), Some((p, "as_list"))),
            PatternKind::Variant { path, args, .. } if path.len() == 1 => {
                let name = &*path[0].name;
                let get = match name {
                    "str" => "as_str",
                    "int" => "__int__",
                    "float" => "as_float",
                    "bool" => "as_bool",
                    "list" | "tuple" => "as_list",
                    "dict" => "as_dict",
                    _ => return None,
                };
                let part = match args.as_deref() {
                    None | Some([]) => None,
                    Some([q]) => Some((q, get)),
                    _ => return None,
                };
                (self.is_kind(v.clone(), name, span), part)
            }
            _ => return None,
        };
        let test = match more {
            Some((q, get)) => {
                let x = method(self, get);
                let of_tuple = matches!(&p.kind, PatternKind::Variant { path, .. } if &*path[0].name == "tuple");
                let x = if of_tuple { self.prelude_call("tuple", vec![x], span) } else { x };
                let (inner, _) = self.pattern(q, x, false, binds);
                and(test, inner)
            }
            None => test,
        };
        Some((TExpr { span, ..test }, Pat::Con(Con::Literal(format!("{span:?}")), vec![])))
    }

    /// `case Player(name=n)` and `case Color.RED` for a value of any kind.
    fn thing_pattern(&mut self, p: &'a Pattern, path: &'a [Ident], v: &TExpr, binds: &mut Binds) -> Option<(TExpr, Pat)> {
        if self.cxr().env.is_std || self.strict {
            return None;
        }
        let (module, span) = (self.cxr().env.module, p.span);
        let of = |s: &Self, path: &[Ident]| if path.is_empty() { None } else { s.d.lookup_path(module, path).and_then(|e| e.ty) };
        let d = of(self, path).or_else(|| of(self, &path[..path.len() - 1]))?;
        let mut ty = self.t.mk(TyK::Nom(d, Rc::from([])));
        if self.is_json(ty) {
            return None;
        }
        let known = self.d.ty(d).generics.len();
        if known > 0 {
            // `class Ok(Generic[T])`: there may be an `Ok[int]` and an `Ok[str]` among the values.
            let args: Vec<Ty> = (0..known).map(|_| self.t.fresh()).collect();
            let open = self.t.mk(TyK::Nom(d, args.into()));
            let all = self.kinds_of(open);
            let [one] = all[..] else { return self.any_thing_pattern(p, open, &all, v, binds) };
            ty = one;
        }
        let test = self.thing_is(v.clone(), ty);
        let x = self.thing_unchecked(v.clone(), ty).unwrap_or_else(|| TExpr::new(TK::Zero, ty, span));
        let (inner, _) = self.pattern(p, x, false, binds);
        Some((TExpr { span, ..and(test, inner) }, Pat::Con(Con::Literal(format!("{span:?}")), vec![])))
    }

    /// `case Ok(x)` where the value may be one of several kinds of `Ok`: what its fields have is of any kind, too.
    fn any_thing_pattern(&mut self, p: &'a Pattern, open: Ty, all: &[Ty], v: &TExpr, binds: &mut Binds) -> Option<(TExpr, Pat)> {
        let PatternKind::Variant { path, args, .. } = &p.kind else { return None };
        let span = p.span;
        let mut test = boolean(false, span);
        for (i, t) in all.iter().enumerate() {
            let is = self.thing_is(v.clone(), *t);
            test = if i == 0 { is } else { or(test, is) };
        }
        let args = args.as_deref().unwrap_or_default();
        let order: Vec<Ident> = match self.positions(open) {
            Some(names) => names,
            None => self.data_fields(open).into_iter().map(|f| Ident { name: f.0, span }).collect(),
        };
        for (at, q) in args.iter().enumerate() {
            let (n, q) = match &q.kind {
                PatternKind::Field(n, q) => (n.clone(), &**q),
                _ => match order.get(at) {
                    Some(n) => (n.clone(), q),
                    None => {
                        self.wrong_parts(&path[path.len() - 1].name, order.len(), args.len(), span);
                        return Some((TExpr::error(span), Pat::Any));
                    }
                },
            };
            let x = self.thing_field(v, &n, q.span, None).unwrap_or_else(|| v.clone());
            let (x, _) = self.pattern(q, x, false, binds);
            test = and(test, x);
        }
        Some((TExpr { span, ..test }, Pat::Con(Con::Literal(format!("{span:?}")), vec![])))
    }

    /// An error or a result: what an element of `gather(..., return_exceptions=True)` can be.
    fn outcome_parts(&mut self, ty: Ty) -> Option<[Ty; 2]> {
        let result = self.outcome(ty).filter(|_| !self.cxr().env.is_std)?;
        Some([self.error_type(), result])
    }

    /// The pattern asks for an error (0) or for a result (1). None: it takes both.
    fn outcome_side(&mut self, p: &Pattern) -> Option<usize> {
        match &p.kind {
            PatternKind::Wildcard | PatternKind::Rest(_) | PatternKind::Name(_) => None,
            PatternKind::As(q, _) | PatternKind::Field(_, q) => self.outcome_side(q),
            PatternKind::Or(ps) => {
                let first = self.outcome_side(ps.first()?);
                ps.iter().all(|q| self.outcome_side(q) == first).then_some(first)?
            }
            PatternKind::Variant { path, .. } => {
                let class = self.d.lookup_path(self.cxr().env.module, path).and_then(|e| e.ty);
                let is_error = class.is_some_and(|c| std::iter::successors(Some(c), |d| self.d.ty(*d).base_decl).any(|d| Some(d) == self.d.error_class));
                Some(usize::from(!is_error))
            }
            PatternKind::Literal(_) | PatternKind::Tuple(_) | PatternKind::List(_) | PatternKind::Dict(_) => Some(1),
        }
    }

    fn outcome_pattern(&mut self, p: &'a Pattern, v: &TExpr, ts: [Ty; 2], binds: &mut Binds) -> Option<(TExpr, Pat)> {
        let side = self.outcome_side(p)?;
        let failed = self.method_call_typed(v.clone(), "__failed", vec![], p.span);
        let part = self.part_of_outcome(v.clone(), ts[side]);
        let (test, pat) = self.pattern(p, part, false, binds);
        let first = if side == 0 { failed } else { not(failed) };
        Some((TExpr { span: p.span, ..and(first, test) }, Pat::Con(Con::Index(side), vec![pat])))
    }

    /// The test whether `v` matches, and what it covers. `v` can be evaluated any number of times.
    fn pattern(&mut self, p: &'a Pattern, v: TExpr, top: bool, binds: &mut Binds) -> (TExpr, Pat) {
        let span = p.span;
        let ty = self.concrete(v.ty);
        let kind = self.t.get(ty);
        let yes = boolean(true, span);
        if matches!(kind, TyK::Error) {
            return self.bad_pattern(p, binds);
        }
        if let PatternKind::Wildcard = p.kind {
            return (yes, Pat::Any);
        }
        // `case ["go", x]` for a list without elements: they would be texts.
        if let (TyK::Optional(t), PatternKind::Variant { .. }) = (&kind, &p.kind) {
            // `last = None` in front of the loop that gives it a value
            if self.t.open_var(*t).is_some() && self.put_off(*t, span) {
                return self.bad_pattern(p, binds);
            }
        }
        if let (TyK::Var(_), PatternKind::Literal(e)) = (&kind, &p.kind) {
            if self.put_off(ty, span) {
                return self.bad_pattern(p, binds);
            }
            let x = self.value(e, None);
            if self.t.unify(ty, x.ty) && !matches!(self.t.kind_ref(ty), TyK::Var(_)) {
                return self.pattern(p, v, top, binds);
            }
        }
        if let PatternKind::Variant { path, value: Some(e), .. } = &p.kind {
            if self.names_value(path, ty) {
                return self.value_pattern(path, e, v, span);
            }
        }
        if let TyK::Optional(t) = kind {
            if matches!(&p.kind, PatternKind::Literal(e) if matches!(e.kind, ExprKind::None)) {
                return (TExpr { span, ..is_none(v) }, Pat::Con(Con::Index(0), vec![]));
            }
            // A name inside a larger pattern takes the optional as it is.
            let binds_all = matches!(&p.kind, PatternKind::Name(n) if !top && !self.names_case(n, t));
            if !binds_all {
                let (test, pat) = self.pattern(p, unwrap(v.clone(), t, false), false, binds);
                return (and(TExpr { span, ..not(is_none(v)) }, test), Pat::Con(Con::Index(1), vec![pat]));
            }
        }
        if let Some(ts) = self.outcome_parts(ty) {
            if let Some(r) = self.outcome_pattern(p, &v, ts, binds) {
                return r;
            }
        }
        if let Some(r) = self.kind_pattern(p, &v, ty, binds) {
            return r;
        }
        match &p.kind {
            PatternKind::Wildcard => (yes, Pat::Any),
            PatternKind::Name(n) => {
                if let TyK::Nom(d, _) = kind {
                    let is_enum = self.d.ty(d).kind == TypeKind::Enum;
                    if self.names_case(n, ty) {
                        return self.case(p, std::slice::from_ref(n), None, v, ty, binds);
                    }
                    if is_enum {
                        let names: Vec<Name> = self.d.ty(d).variants.iter().map(|v| v.name.name.clone()).collect();
                        let upper = n.name.chars().next().is_some_and(char::is_uppercase);
                        if upper || names.iter().any(|v| v.to_lowercase() == n.name.to_lowercase()) {
                            return self.case(p, std::slice::from_ref(n), None, v, ty, binds);
                        }
                    }
                }
                binds.push((n.clone(), TExpr { span: n.span, ..v }));
                (yes, Pat::Any)
            }
            PatternKind::Literal(e) => {
                if let (ExprKind::None, TyK::NoneT) = (&e.kind, &kind) {
                    return (yes, Pat::Any);
                }
                if self.is_plain_enum(ty) && self.may_equal(e, ty) {
                    let value = self.plain_value(v);
                    let (test, _) = self.pattern(p, value, false, binds);
                    return (test, Pat::Con(Con::Literal(format!("{span:?}")), vec![]));
                }
                if let (ExprKind::Int(n @ (0 | 1)), TyK::Bool) = (&e.kind, &kind) {
                    let test = if *n == 1 { v } else { not(v) };
                    return (TExpr { span, ..test }, Pat::Con(Con::Index(*n as usize), vec![]));
                }
                if let ExprKind::None = e.kind {
                    let shown = self.show(ty);
                    self.err(span, format!("a `{shown}` is never none"), format!("`{shown}` tidak pernah kosong"));
                    return self.bad_pattern(p, binds);
                }
                let x = self.value(e, Some(ty));
                if let Some(data) = bytes_literal(e) {
                    if matches!(x.kind, TK::Error) {
                        return self.bad_pattern(p, binds);
                    }
                    if x.ty == ty {
                        let test = self.cmp_typed(CmpOp::Eq, v, x, span);
                        return (test, Pat::Con(Con::Literal(format!("{data:?}")), vec![]));
                    }
                }
                let key = match &x.kind {
                    TK::Int(v) => v.to_string(),
                    TK::Float(v) => format!("{v:?}"),
                    TK::Str(s) => format!("{s:?}"),
                    TK::Bool(b) => {
                        if kind == TyK::Bool {
                            let test = if *b { v } else { not(v) };
                            return (TExpr { span, ..test }, Pat::Con(Con::Index(usize::from(*b)), vec![]));
                        }
                        b.to_string()
                    }
                    _ => String::new(),
                };
                let fits = matches!(
                    (&kind, &x.kind),
                    (TyK::Int(_) | TyK::Float(_), TK::Int(_) | TK::Float(_)) | (TyK::Str, TK::Str(_))
                );
                if !fits {
                    if !matches!(x.kind, TK::Error) {
                        let (s, l) = (self.show(ty), self.show(x.ty));
                        self.err(
                            span,
                            format!("this pattern is a `{l}`, but the value is a `{s}`"),
                            format!("pola ini `{l}`, padahal nilainya `{s}`"),
                        );
                    }
                    return self.bad_pattern(p, binds);
                }
                let test = self.cmp_typed(CmpOp::Eq, v, x, span);
                (test, Pat::Con(Con::Literal(key), vec![]))
            }
            PatternKind::Variant { path, args, .. } => self.case(p, path, args.as_deref(), v, ty, binds),
            PatternKind::Tuple(ps) | PatternKind::List(ps) => match kind {
                TyK::Tuple(ts) => self.tuple_pattern(p, ps, v, &ts, binds),
                TyK::List(t) => self.list_pattern(p, ps, v, t, binds),
                TyK::Nom(..) if self.long_tuple(ty).is_some() => {
                    let (_, items) = self.fields(ty)[0];
                    let &TyK::List(t) = self.t.kind_ref(items) else { return self.bad_pattern(p, binds) };
                    let items = TExpr::new(TK::Field(v.boxed(), 0), items, span);
                    let (test, _) = self.list_pattern(p, ps, items, t, binds);
                    (test, Pat::Con(Con::Literal(format!("{span:?}")), vec![]))
                }
                TyK::Nom(..) if self.is_named_tuple(ty) => {
                    let TyK::Nom(d, _) = kind else { return self.bad_pattern(p, binds) };
                    let name = self.d.ty(d).name.to_string();
                    let (need, found) = (self.fields(ty).len(), ps.len());
                    if need != found {
                        self.wrong_parts(&name, need, found, span);
                        return self.bad_pattern(p, binds);
                    }
                    match self.object_pattern(&name, ps, v, ty, span, binds) {
                        Some((test, pats)) => (test, Pat::Con(Con::Index(0), pats)),
                        None => self.bad_pattern(p, binds),
                    }
                }
                _ => {
                    let shown = self.show(ty);
                    let (en, id) = if matches!(p.kind, PatternKind::Tuple(_)) { ("tuple", "tuple") } else { ("list", "list") };
                    self.err(
                        span,
                        format!("a {en} pattern cannot match a `{shown}`"),
                        format!("pola {id} tidak bisa cocok dengan `{shown}`"),
                    );
                    self.bad_pattern(p, binds)
                }
            },
            PatternKind::Dict(kvs) => {
                let TyK::Dict(k, t) = kind else {
                    let shown = self.show(ty);
                    self.err(span, format!("a dict pattern cannot match a `{shown}`"), format!("pola dict tidak bisa cocok dengan `{shown}`"));
                    return self.bad_pattern(p, binds);
                };
                let mut test = yes;
                let mut keys = vec![];
                for (key, q) in kvs {
                    if let PatternKind::Rest(rest) = &q.kind {
                        if let Some(rest) = rest {
                            let all = TExpr::new(TK::ListLit(std::mem::take(&mut keys)), self.t.list(k), q.span);
                            let others = self.prelude_call("__dict_without", vec![v.clone(), all], q.span);
                            binds.push((rest.clone(), others));
                        }
                        continue;
                    }
                    let key = self.expr_to(key, k, &Why::Index);
                    keys.push(key.clone());
                    test = and(test, builtin(Builtin::DictHas, vec![v.clone(), key.clone()], BOOL, q.span));
                    let value = TExpr::new(TK::DictIndex(v.clone().boxed(), key.boxed()), t, q.span);
                    let (x, _) = self.pattern(q, value, false, binds);
                    test = and(test, x);
                }
                // No two of them are compared: other keys may always be missing.
                let pat = if kvs.iter().all(|(_, q)| matches!(q.kind, PatternKind::Rest(_))) { Pat::Any } else { Pat::Con(Con::Literal(format!("{span:?}")), vec![]) };
                (TExpr { span, ..test }, pat)
            }
            PatternKind::Or(ps) => {
                let mut test = boolean(false, span);
                let mut pats = vec![];
                for q in ps {
                    if self.is_open(ty) && self.never_matches(q, ty) {
                        continue;
                    }
                    let mut own = vec![];
                    let (x, pat) = self.pattern(q, v.clone(), false, &mut own);
                    if let Some((n, _)) = own.first() {
                        let n = n.clone();
                        self.diag(
                            Diag::error(
                                n.span,
                                "alternatives inside a pattern cannot bind names",
                                "pilihan di dalam sebuah pola tidak bisa mengikat nama",
                            )
                            .help(
                                "write the whole patterns: `case [\"a\", x] | [\"b\", x]`",
                                "tulis polanya secara utuh: `kasus [\"a\", x] | [\"b\", x]`",
                            ),
                        );
                        return self.bad_pattern(p, binds);
                    }
                    test = or(test, x);
                    pats.push(pat);
                }
                (TExpr { span, ..test }, Pat::Or(pats))
            }
            PatternKind::As(q, n) => {
                let r = self.pattern(q, v.clone(), false, binds);
                binds.push((n.clone(), TExpr { span: n.span, ..v }));
                r
            }
            // Only inside another pattern, where they are handled.
            PatternKind::Rest(_) | PatternKind::Field(..) => self.bad_pattern(p, binds),
        }
    }

    fn tuple_pattern(&mut self, p: &'a Pattern, ps: &'a [Pattern], v: TExpr, ts: &[Ty], binds: &mut Binds) -> (TExpr, Pat) {
        let span = p.span;
        let star = ps.iter().position(|p| matches!(p.kind, PatternKind::Rest(_)));
        let need = ps.len() - usize::from(star.is_some());
        if ts.len() < need || (star.is_none() && ts.len() != need) {
            let (en, id) = if star.is_some() { ("at least ", "paling sedikit ") } else { ("", "") };
            self.err(
                span,
                format!("this pattern has {en}{need} parts, but the tuple has {}", ts.len()),
                format!("pola ini punya {id}{need} bagian, padahal tuple-nya punya {}", ts.len()),
            );
            return self.bad_pattern(p, binds);
        }
        let field = |i: usize, span: Span| match &v.kind {
            TK::TupleLit(xs) => xs[i].clone(),
            _ => TExpr::new(TK::TupleField(v.clone().boxed(), i as u32), ts[i], span),
        };
        let mut test = boolean(true, span);
        let mut pats = vec![];
        let mut at = 0;
        for q in ps {
            if let PatternKind::Rest(name) = &q.kind {
                let n = ts.len() - need;
                if let Some(name) = name {
                    let parts = (at..at + n).map(|i| Piece::One(Av::T(field(i, q.span)))).collect();
                    binds.push((name.clone(), self.pack(parts, None, name.span)));
                }
                pats.extend(vec![Pat::Any; n]);
                at += n;
                continue;
            }
            let (x, pat) = self.pattern(q, field(at, q.span), false, binds);
            test = and(test, x);
            pats.push(pat);
            at += 1;
        }
        (TExpr { span, ..test }, Pat::Con(Con::Index(0), pats))
    }

    /// `[a, *rest, b]`: the length decides first, then the elements.
    fn list_pattern(&mut self, p: &'a Pattern, ps: &'a [Pattern], v: TExpr, t: Ty, binds: &mut Binds) -> (TExpr, Pat) {
        let span = p.span;
        let star = ps.iter().position(|p| matches!(p.kind, PatternKind::Rest(_)));
        let need = ps.len() - usize::from(star.is_some());
        let len = builtin(Builtin::ListLen, vec![v.clone()], INT, span);
        let mut test = match star {
            Some(_) if need == 0 => boolean(true, span),
            Some(_) => binary(BinOp::Ge, len, int_lit(need as i128, span)),
            None => binary(BinOp::Eq, len, int_lit(need as i128, span)),
        };
        let (mut first, mut last) = (vec![], vec![]);
        for (i, q) in ps.iter().enumerate() {
            let after = ps.len() - i;
            if let PatternKind::Rest(name) = &q.kind {
                if let Some(name) = name {
                    binds.push((name.clone(), self.middle(&v, i, after - 1, name.span)));
                }
                continue;
            }
            let behind = star.is_some_and(|s| i > s);
            let at = if behind { self.from_end(&v, after, q.span) } else { int_lit(i as i128, q.span) };
            let x = TExpr::new(TK::Index(v.clone().boxed(), at.boxed(), true), t, q.span);
            let (x, pat) = self.pattern(q, x, false, binds);
            test = and(test, x);
            if behind { last.push(pat) } else { first.push(pat) }
        }
        let pat = if star.is_some() && need == 0 { Pat::Any } else { Pat::List(first, star.map(|_| last)) };
        (TExpr { span, ..test }, pat)
    }

    fn wrong_parts(&mut self, name: &str, need: usize, found: usize, span: Span) {
        self.err(
            span,
            format!("`{name}` has {need} field{}, but the pattern has {found}", if need == 1 { "" } else { "s" }),
            format!("`{name}` punya {need} field, tetapi polanya punya {found}"),
        );
    }

    /// `(x, y=0)` behind the name of a class or struct: the test, and what it says about each field. Behind them stands what it
    /// says about properties.
    fn object_pattern(&mut self, name: &str, ps: &'a [Pattern], v: TExpr, ty: Ty, span: Span, binds: &mut Binds) -> Option<(TExpr, Vec<Pat>)> {
        let all = self.fields(ty);
        let fields: Vec<(Name, Ty)> = all.iter().map(|f| (crate::attr_props::shown(&f.0).into(), f.1)).collect();
        let mut test = boolean(true, span);
        let mut pats = vec![Pat::Any; fields.len()];
        let order: Vec<Ident> = match self.positions(ty) {
            Some(names) => names,
            None => self.data_fields(ty).into_iter().map(|f| Ident { name: f.0, span }).collect(),
        };
        for (at, q) in ps.iter().enumerate() {
            let (n, q) = match &q.kind {
                PatternKind::Field(n, q) => (n, &**q),
                _ if at >= order.len() => {
                    self.wrong_parts(name, order.len(), ps.len(), span);
                    return None;
                }
                _ => (&order[at], q),
            };
            let i = match fields.iter().position(|f| f.0 == n.name) {
                Some(i) => i,
                // `case Rect(area=12)` where `area` is a property
                None if self.getter(ty, &n.name).is_some() => {
                    let x = self.field_of(v.clone(), n, q.span, None);
                    let x = self.rvalue(x);
                    let (x, pat) = self.pattern(q, x, false, binds);
                    test = and(test, x);
                    if !matches!(pat, Pat::Any) {
                        pats.push(pat);
                    }
                    continue;
                }
                None => {
                    let mut d = Diag::error(n.span, format!("`{name}` has no field `{}`", n.name), format!("`{name}` tidak punya field `{}`", n.name));
                    if let Some(b) = scan::best_match(&n.name, fields.iter().map(|f| &*f.0)) {
                        d = d.help(format!("did you mean `{b}`?"), format!("maksud Anda `{b}`?"));
                    }
                    self.diag(d);
                    return None;
                }
            };
            let mut of = fields[i].1;
            if self.t.open_var(of).is_some() && !matches!(q.kind, PatternKind::Wildcard) {
                if self.infer_fields(ty, span) {
                    of = self.field(ty, &n.name).map_or(of, |f| f.1);
                }
                if self.t.open_var(of).is_some() && self.put_off(of, q.span) {
                    return None;
                }
            }
            let field = match all[i].0 == fields[i].0 {
                true => TExpr::new(TK::Field(v.clone().boxed(), i as u32), of, q.span),
                // A property in some class of the family.
                false => self.field_of(v.clone(), &Ident { name: fields[i].0.clone(), span: q.span }, q.span, None),
            };
            let (x, pat) = self.pattern(q, field, false, binds);
            test = and(test, x);
            pats[i] = pat;
        }
        Some((TExpr { span, ..test }, pats))
    }

    /// `__match_args__ = ("x", "y")` of a class or one above it: what `case Point(0, y)` asks for.
    fn positions(&self, ty: Ty) -> Option<Vec<Ident>> {
        let &TyK::Nom(d, _) = self.t.kind_ref(ty) else { return None };
        let asked = |n: &Name| &**n == "__match_args__";
        for t in std::iter::successors(Some(d), |d| self.d.ty(*d).base_decl).map(|d| self.d.ty(d)) {
            let field = t.fields.iter().chain(&t.defaults).find(|f| asked(&f.name)).and_then(|f| f.default);
            let value = field.or_else(|| t.consts.iter().find(|c| asked(&c.0)).and_then(|c| self.d.globals[c.1.ix()].value));
            if let Some(ExprKind::Tuple(xs) | ExprKind::List(xs)) = value.map(|e| &e.kind) {
                let name = |x: &Expr| if let ExprKind::Str(s) = &x.kind { Some(Ident { name: (&**s).into(), span: x.span }) } else { None };
                return xs.iter().map(name).collect();
            }
            if t.methods.contains_key("__is_data") {
                return None;
            }
        }
        None
    }

    /// The name is a variant of the enum `ty`, or a class when `ty` is one.
    fn names_case(&self, n: &Ident, ty: Ty) -> bool {
        let &TyK::Nom(d, _) = self.t.kind_ref(ty) else { return false };
        match self.d.ty(d).kind {
            TypeKind::Enum => self.d.ty(d).variants.iter().any(|v| v.is_named(&n.name)),
            TypeKind::Class => self.d.lookup(self.cxr().env.module, &n.name).is_some_and(|e| e.ty.is_some()),
            TypeKind::Struct => false,
        }
    }

    /// `Circle(r)`, `Shape.Empty`, `Dog(d)`
    fn case(
        &mut self,
        p: &'a Pattern,
        path: &'a [Ident],
        args: Option<&'a [Pattern]>,
        v: TExpr,
        ty: Ty,
        binds: &mut Binds,
    ) -> (TExpr, Pat) {
        let span = p.span;
        let shown_path = path.iter().map(|p| &*p.name).collect::<Vec<_>>().join(".");
        let name = &path[path.len() - 1];
        let decl = match self.t.get(ty) {
            TyK::Nom(d, _) => Some((d, self.d.ty(d).kind)),
            _ => None,
        };
        let module = self.cxr().env.module;
        match decl {
            // `case Color():`
            Some((d, TypeKind::Enum)) if args.is_some_and(|a| a.is_empty()) && self.d.lookup_path(module, path).is_some_and(|e| e.ty == Some(d)) => {
                (boolean(true, span), Pat::Any)
            }
            Some((d, TypeKind::Enum)) => {
                let shown = self.show(ty);
                let right_type = path.len() == 1
                    || self.d.lookup_path(module, &path[..path.len() - 1]).is_some_and(|e| e.ty == Some(d) || e.alias.is_some());
                let found = self.d.ty(d).variants.iter().position(|v| v.is_named(&name.name)).filter(|_| right_type);
                let Some(i) = found else {
                    let names: Vec<Name> = self.d.ty(d).variants.iter().map(|v| v.name.name.clone()).collect();
                    let mut d = Diag::error(
                        span,
                        format!("`{shown_path}` is not a variant of `{shown}`"),
                        format!("`{shown_path}` bukan varian dari `{shown}`"),
                    );
                    d = match scan::best_match(&name.name, names.iter().map(|n| &**n)) {
                        Some(b) => d.help(format!("did you mean `{b}`?"), format!("maksud Anda `{b}`?")),
                        None => d.help(
                            format!("its variants are {}", names.join(", ")),
                            format!("variannya adalah {}", names.join(", ")),
                        ),
                    };
                    self.diag(d);
                    return self.bad_pattern(p, binds);
                };
                if let Some(q) = args.unwrap_or(&[]).iter().find(|q| matches!(q.kind, PatternKind::Field(..))) {
                    self.diag(
                        Diag::error(q.span, "the parts of a variant have no names in a pattern", "bagian varian tidak bernama di dalam pola")
                            .help("write them in order: `case Rect(w, h)`", "tulis menurut urutan: `kasus Rect(w, h)`"),
                    );
                    return self.bad_pattern(p, binds);
                }
                let types = self.variant_fields(ty, i);
                let n = types.len();
                let given = args.map(|a| a.len());
                if given.unwrap_or(0) != n {
                    let blanks = vec!["_"; n].join(", ");
                    let fix = if n == 0 { name.name.to_string() } else { format!("{}({blanks})", name.name) };
                    let at = self.d.ty(d).variants[i].name.span;
                    let found = given.unwrap_or(0);
                    self.diag(
                        Diag::error(
                            span,
                            format!("`{}` has {n} field{}, but the pattern has {found}", name.name, if n == 1 { "" } else { "s" }),
                            format!("`{}` punya {n} isi, tetapi polanya punya {found}", name.name),
                        )
                        .note(at, "declared here", "dideklarasikan di sini")
                        .help(format!("write `{fix}`"), format!("tulis `{fix}`")),
                    );
                    return self.bad_pattern(p, binds);
                }
                let tag = TExpr::new(TK::EnumTag(v.clone().boxed()), INT, span);
                let mut test = match &v.kind {
                    TK::EnumLit(k, _) => boolean(*k as usize == i, span),
                    _ if self.d.ty(d).variants.len() == 1 => boolean(true, span),
                    _ => binary(BinOp::Eq, tag, int_lit(i as i128, span)),
                };
                let mut pats = vec![];
                for (k, (q, t)) in args.unwrap_or(&[]).iter().zip(types).enumerate() {
                    let field = TExpr::new(TK::EnumField(v.clone().boxed(), i as u32, k as u32), t, q.span);
                    let (x, pat) = self.pattern(q, field, false, binds);
                    test = and(test, x);
                    pats.push(pat);
                }
                (TExpr { span, ..test }, Pat::Con(Con::Index(i), pats))
            }
            Some((_, TypeKind::Class)) => {
                let te = ast::TypeExpr { kind: ast::TypeExprKind::Name { path: path.to_vec(), args: vec![] }, span: name.span };
                let target = self.lower_type(&te);
                if self.t.has_error(target) {
                    return self.bad_pattern(p, binds);
                }
                let shown = self.show(ty);
                let is_data = self.find_method(target, "__is_data", Some(0)).is_some() || self.positions(target).is_some();
                let parts = args.filter(|a| !a.is_empty() && (is_data || a.iter().any(|q| matches!(q.kind, PatternKind::Field(..)))));
                let bind = match args {
                    None | Some([]) => None,
                    Some(_) if parts.is_some() => None,
                    Some([q]) => match &q.kind {
                        PatternKind::Wildcard => None,
                        PatternKind::Name(n) => Some(n),
                        _ => {
                            self.err(
                                q.span,
                                "a class pattern can only bind the object to a name",
                                "pola kelas hanya bisa mengikat objeknya ke sebuah nama",
                            );
                            return self.bad_pattern(p, binds);
                        }
                    },
                    Some(_) => {
                        self.diag(
                            Diag::error(
                                span,
                                "a class pattern takes one name for the object",
                                "pola kelas menerima satu nama untuk objeknya",
                            )
                            .help(
                                format!("write the names of the fields: `case {shown_path}(field=x)`; only a `@dataclass` has an order"),
                                format!("tulis nama atributnya: `kasus {shown_path}(atribut=x)`; hanya `@dataclass` yang punya urutan"),
                            ),
                        );
                        return self.bad_pattern(p, binds);
                    }
                };
                let Some(always) = self.can_be(ty, target) else {
                    self.err(
                        span,
                        format!("a `{shown}` is never a `{shown_path}`"),
                        format!("`{shown}` tidak pernah berupa `{shown_path}`"),
                    );
                    return self.bad_pattern(p, binds);
                };
                if let Some(parts) = parts {
                    let v = if self.t.shallow(ty) == self.t.shallow(target) { v } else { TExpr::new(if always { TK::Upcast(v.boxed()) } else { TK::Downcast(v.boxed()) }, target, span) };
                    let is_class = match &v.kind {
                        TK::Downcast(o) => TExpr::new(TK::IsInstance(o.clone(), target), BOOL, span),
                        _ => boolean(true, span),
                    };
                    let Some((test, pats)) = self.object_pattern(&shown_path, parts, v, target, span, binds) else { return self.bad_pattern(p, binds) };
                    let whole = pats.iter().all(|p| matches!(p, Pat::Any));
                    let pat = match (whole, always) {
                        (true, true) => Pat::Any,
                        (true, false) => self.class_pat(ty, target),
                        // Two such cases are not compared.
                        (false, _) => Pat::Con(Con::Literal(format!("{span:?}")), vec![]),
                    };
                    return (TExpr { span, ..and(is_class, test) }, pat);
                }
                if always {
                    if let Some(n) = bind {
                        binds.push((n.clone(), TExpr { span: n.span, ..v }));
                    }
                    return (boolean(true, span), Pat::Any);
                }
                if let Some(n) = bind {
                    binds.push((n.clone(), TExpr::new(TK::Downcast(v.clone().boxed()), target, n.span)));
                }
                let test = TExpr::new(TK::IsInstance(v.boxed(), target), BOOL, span);
                (test, self.class_pat(ty, target))
            }
            Some((d, TypeKind::Struct)) if self.d.lookup_path(module, path).is_some_and(|e| e.ty == Some(d) || e.alias.is_some()) => {
                match self.object_pattern(&shown_path, args.unwrap_or(&[]), v, ty, span, binds) {
                    Some((test, pats)) if pats.len() == self.fields(ty).len() => (test, Pat::Con(Con::Index(0), pats)),
                    Some((test, _)) => (test, Pat::Con(Con::Literal(format!("{span:?}")), vec![])),
                    None => self.bad_pattern(p, binds),
                }
            }
            _ => {
                let shown = self.show(ty);
                self.err(
                    span,
                    format!("`{shown_path}` cannot match a value of type `{shown}`"),
                    format!("`{shown_path}` tidak bisa cocok dengan nilai bertipe `{shown}`"),
                );
                self.bad_pattern(p, binds)
            }
        }
    }

    /// `case Config.LIMIT:`, `case math.pi:` and `case self.limit:` compare with a value; `case Shape.Empty:` and
    /// `case shapes.Circle:` ask for a variant or a class.
    fn names_value(&mut self, path: &[Ident], ty: Ty) -> bool {
        let module = self.cxr().env.module;
        let whole = self.d.lookup_path(module, path);
        if whole.is_some_and(|e| e.var.is_none() && (e.ty.is_some() || e.alias.is_some())) {
            return false;
        }
        let Some((name, of)) = path.split_last() else { return false };
        let Some(e) = self.d.lookup_path(module, of).filter(|e| e.var.is_none()) else { return true };
        let Some(d) = e.ty else { return e.alias.is_none() };
        if self.d.ty(d).kind != TypeKind::Enum || self.d.ty(d).consts.iter().any(|c| c.0 == name.name) {
            return true;
        }
        // `case Level.LOW:` for a number, where `class Level(IntEnum)`
        let ty = match self.t.get(ty) {
            TyK::Optional(t) => t,
            _ => ty,
        };
        let plain = self.t.mk(TyK::Nom(d, Rc::from([])));
        let known = self.d.ty(d).variants.iter().any(|v| v.is_named(&name.name));
        known && self.d.ty(d).generics.is_empty() && (matches!(self.t.kind_ref(ty), TyK::Int(_) | TyK::Float(_) | TyK::Str) || self.has_kinds(ty)) && self.is_plain_enum(plain)
    }

    fn value_pattern(&mut self, path: &[Ident], e: &'a Expr, v: TExpr, span: Span) -> (TExpr, Pat) {
        let hint = (!self.has_kinds(v.ty)).then_some(v.ty);
        let x = self.value(e, hint);
        let pat = match &x.kind {
            TK::Int(n) => n.to_string(),
            TK::Str(s) => format!("{s:?}"),
            _ => path.iter().map(|n| &*n.name).collect::<Vec<_>>().join("."),
        };
        let pat = Pat::Con(Con::Literal(pat), vec![]);
        let inner = |t: TyK| if let TyK::Optional(t) = t { Some(t) } else { None };
        if let (Some(t), false) = (inner(self.t.get(v.ty)), matches!(self.t.kind_ref(x.ty), TyK::Optional(_) | TyK::NoneT)) {
            let (test, _) = self.equals(unwrap(v.clone(), t, false), x, pat.clone(), span);
            return (and(TExpr { span, ..not(is_none(v)) }, test), Pat::Con(Con::Index(1), vec![pat]));
        }
        self.equals(v, x, pat, span)
    }

    /// In a function that serves several types a value of another type is just not equal.
    fn equals(&mut self, v: TExpr, x: TExpr, pat: Pat, span: Span) -> (TExpr, Pat) {
        if !self.is_open(v.ty) {
            return (TExpr { span, ..self.cmp_typed(CmpOp::Eq, v, x, span) }, pat);
        }
        let never = (boolean(false, span), pat.clone());
        if !self.can_equal(v.ty, x.ty) {
            return never;
        }
        let before = self.moment();
        let test = self.cmp_typed(CmpOp::Eq, v, x, span);
        if self.failed_since(&before) {
            self.go_back(&before);
            return never;
        }
        (TExpr { span, ..test }, pat)
    }

    fn can_equal(&mut self, a: Ty, b: Ty) -> bool {
        let number = |k: TyK| matches!(k, TyK::Int(_) | TyK::Float(_) | TyK::Bool);
        if number(self.t.get(a)) && number(self.t.get(b)) || [a, b].iter().any(|t| matches!(self.t.kind_ref(*t), TyK::Nom(..) | TyK::Error)) {
            return true;
        }
        let mark = self.t.mark();
        let joined = self.join_types(a, b).is_some();
        self.t.rollback(mark);
        joined
    }

    /// None: a `ty` is never a `target`. True: it always is.
    fn can_be(&mut self, ty: Ty, target: Ty) -> Option<bool> {
        if self.t.shallow(ty) == self.t.shallow(target) || (self.is_class(target) && self.upcast_path(ty, target).is_some()) {
            return Some(true);
        }
        (self.is_class(target) && (self.upcast_path(target, ty).is_some() || self.sideways(ty, target).is_some())).then_some(false)
    }

    /// The classes of all objects that a `d` can be, if `d` itself has none: it is abstract, never
    /// made, or stands for `A | B`.
    pub(super) fn leaves(&self, d: DeclId) -> Option<Vec<DeclId>> {
        let none = |d: DeclId| self.d.ty(d).name.contains('|') || self.unmade.contains(&d) || self.missing_method(d).is_some();
        if !none(d) || !self.d.ty(d).generics.is_empty() {
            return None;
        }
        let (mut out, mut todo) = (vec![], vec![d]);
        while let Some(c) = todo.pop() {
            if !none(c) && !out.contains(&c) {
                out.push(c);
            }
            todo.extend(self.d.real_children(c).into_iter().rev());
        }
        Some(out)
    }

    /// What a test for the class `target` covers.
    fn class_pat(&mut self, ty: Ty, target: Ty) -> Pat {
        let (TyK::Nom(d, _), TyK::Nom(t, _)) = (self.t.get(ty), self.t.get(target)) else { return Pat::Any };
        let Some(leaves) = self.leaves(d) else { return Pat::Con(Con::Literal(self.show(target)), vec![]) };
        let below = |c: DeclId| self.d.is_a(c, t);
        let mut all: Vec<Pat> = (0..leaves.len()).filter(|i| below(leaves[*i])).map(|i| Pat::Con(Con::Index(i), vec![])).collect();
        if all.len() == 1 { all.remove(0) } else { Pat::Or(all) }
    }

    // --------------------------------------------- missing and useless cases

    /// All constructors of a type with their field types; `None` when they cannot be listed.
    /// Lists are told apart up to the length that the patterns `ps` can see.
    fn constructors<'p>(&mut self, ty: Ty, ps: impl Iterator<Item = &'p Pat>) -> Option<Vec<Vec<Ty>>> {
        if let Some(ts) = self.outcome_parts(ty) {
            return Some(ts.map(|t| vec![t]).to_vec());
        }
        match self.kind(ty) {
            TyK::List(t) => {
                let (mut exact, mut first, mut last) = (0, 0, 0);
                for p in ps {
                    match p {
                        Pat::List(a, None) => exact = exact.max(a.len() + 1),
                        Pat::List(a, Some(b)) => (first, last) = (first.max(a.len()), last.max(b.len())),
                        _ => {}
                    }
                }
                Some((0..=exact.max(first + last)).map(|n| vec![t; n]).collect())
            }
            TyK::Bool => Some(vec![vec![], vec![]]),
            TyK::Optional(t) => Some(vec![vec![], vec![t]]),
            TyK::Tuple(ts) => Some(vec![ts.to_vec()]),
            TyK::Nom(d, _) if self.d.ty(d).kind == TypeKind::Enum => {
                let n = self.d.ty(d).variants.len();
                Some((0..n).map(|i| self.variant_fields(ty, i)).collect())
            }
            TyK::Nom(d, _) if self.d.ty(d).kind == TypeKind::Struct && self.long_tuple(ty).is_none() => {
                Some(vec![self.fields(ty).into_iter().map(|f| f.1).collect()])
            }
            TyK::Nom(d, _) if self.d.ty(d).kind == TypeKind::Class => Some(vec![vec![]; self.leaves(d)?.len()]),
            _ => None,
        }
    }

    /// Alternatives in the first column become rows of their own.
    fn split<'p>(rows: &'p [Vec<Pat>], fuel: &mut u32) -> Cow<'p, [Vec<Pat>]> {
        fn add(r: &[Pat], out: &mut Vec<Vec<Pat>>) {
            match r {
                [Pat::Or(ps), rest @ ..] => ps.iter().for_each(|p| add(&[std::slice::from_ref(p), rest].concat(), out)),
                _ => out.push(r.to_vec()),
            }
        }
        if !rows.iter().any(|r| matches!(r[..], [Pat::Or(_), ..])) {
            return Cow::Borrowed(rows);
        }
        let mut out = vec![];
        rows.iter().for_each(|r| add(r, &mut out));
        Self::pay(fuel, rows, &out);
        Cow::Owned(out)
    }

    /// Pays for going through `rows` and copying some of them. A big enum has as many cases as
    /// constructors, so that skipping a row must cost much less than copying one.
    fn pay(fuel: &mut u32, rows: &[Vec<Pat>], copied: &[Vec<Pat>]) {
        *fuel = fuel.saturating_sub((1 + rows.len() / 64 + copied.len()) as u32);
    }

    /// Rows that still match after the first column turned out to be `con`.
    fn specialise(rows: &[Vec<Pat>], con: &Con, arity: usize, fuel: &mut u32) -> Vec<Vec<Pat>> {
        let mut out = vec![];
        for r in rows {
            let mut new = match &r[0] {
                Pat::Any => vec![Pat::Any; arity],
                Pat::Con(c, args) if c == con => args.clone(),
                p => match p.of_length(arity) {
                    Some(ps) => ps,
                    None => continue,
                },
            };
            new.extend(r[1..].iter().cloned());
            out.push(new);
        }
        Self::pay(fuel, rows, &out);
        out
    }

    fn default_rows(rows: &[Vec<Pat>], fuel: &mut u32) -> Vec<Vec<Pat>> {
        let out: Vec<_> = rows.iter().filter(|r| matches!(r[0], Pat::Any)).map(|r| r[1..].to_vec()).collect();
        Self::pay(fuel, rows, &out);
        out
    }

    /// One of the rows matches every value that is left.
    fn all_match(rows: &[Vec<Pat>]) -> bool {
        rows.iter().any(|r| r.iter().all(|p| matches!(p, Pat::Any)))
    }

    /// Some value matches `q` and none of the rows. `fuel` bounds the work for huge patterns.
    fn useful(&mut self, rows: &[Vec<Pat>], q: &[Pat], tys: &[Ty], fuel: &mut u32) -> bool {
        if rows.is_empty() || *fuel == 0 {
            return true;
        }
        if Self::all_match(rows) {
            return false;
        }
        let Some(first) = q.first() else { return false };
        let rows = &*Self::split(rows, fuel);
        if let Pat::Or(ps) = first {
            return ps.iter().any(|p| self.useful(rows, &[std::slice::from_ref(p), &q[1..]].concat(), tys, fuel));
        }
        let cons = self.constructors(tys[0], rows.iter().map(|r| &r[0]).chain([first]));
        match first {
            Pat::Con(c, args) => {
                let fields = match (&cons, c) {
                    (Some(cs), Con::Index(i)) => cs[*i].clone(),
                    _ => vec![],
                };
                let rows = Self::specialise(rows, c, args.len(), fuel);
                let mut q2 = args.clone();
                q2.extend(q[1..].iter().cloned());
                let tys = [&fields[..], &tys[1..]].concat();
                self.useful(&rows, &q2, &tys, fuel)
            }
            Pat::Any | Pat::List(..) | Pat::Or(_) => {
                let mentions = rows.iter().map(|r| &r[0]).chain([first]).any(|p| !matches!(p, Pat::Any));
                if let (Some(cs), true) = (cons, mentions) {
                    return cs.into_iter().enumerate().any(|(i, fields)| {
                        let rows = Self::specialise(rows, &Con::Index(i), fields.len(), fuel);
                        let Some(mut q2) = first.of_length(fields.len()) else { return false };
                        q2.extend(q[1..].iter().cloned());
                        let tys = [&fields[..], &tys[1..]].concat();
                        self.useful(&rows, &q2, &tys, fuel)
                    });
                }
                self.useful(&Self::default_rows(rows, fuel), &q[1..], &tys[1..], fuel)
            }
        }
    }

    /// The rows certainly match every value. `false` if finding out takes too long.
    fn covers_all(&mut self, rows: &[Vec<Pat>], ty: Ty, fuel: &mut u32) -> bool {
        if rows.iter().all(|r| matches!(r[0], Pat::Con(..))) {
            // Most often there are just not enough cases yet.
            let seen: HashSet<usize> =
                rows.iter().filter_map(|r| if let Pat::Con(Con::Index(i), _) = r[0] { Some(i) } else { None }).collect();
            if self.constructors(ty, std::iter::empty()).is_none_or(|c| c.len() > seen.len()) {
                return false;
            }
        }
        self.missing(rows, &[ty], fuel).is_empty() && *fuel > 0
    }

    /// Examples of values that no row matches, one text per column.
    fn missing(&mut self, rows: &[Vec<Pat>], tys: &[Ty], fuel: &mut u32) -> Vec<Vec<String>> {
        if rows.is_empty() {
            return vec![vec!["_".into(); tys.len()]];
        }
        if *fuel == 0 || Self::all_match(rows) {
            return vec![];
        }
        let rows = &*Self::split(rows, fuel);
        let mentions = rows.iter().any(|r| !matches!(r[0], Pat::Any));
        let cons = if mentions { self.constructors(tys[0], rows.iter().map(|r| &r[0])) } else { None };
        let Some(cons) = cons else {
            let mut out = self.missing(&Self::default_rows(rows, fuel), &tys[1..], fuel);
            out.iter_mut().for_each(|w| w.insert(0, "_".into()));
            return out;
        };
        let mut out = vec![];
        let longest = cons.len() - 1;
        for (i, fields) in cons.into_iter().enumerate() {
            let rows = Self::specialise(rows, &Con::Index(i), fields.len(), fuel);
            let inner = [&fields[..], &tys[1..]].concat();
            for mut w in self.missing(&rows, &inner, fuel) {
                let rest = w.split_off(fields.len());
                if i == longest && matches!(self.t.kind_ref(tys[0]), TyK::List(_)) {
                    w.push("*_".into());
                }
                let mut all = vec![self.show_case(tys[0], i, &w)];
                all.extend(rest);
                out.push(all);
                if out.len() >= 12 {
                    return out;
                }
            }
        }
        out
    }

    fn show_case(&self, ty: Ty, i: usize, args: &[String]) -> String {
        match self.t.get(ty) {
            TyK::Bool => (i == 1).to_string(),
            TyK::List(_) => format!("[{}]", args.join(", ")),
            TyK::Optional(_) if i == 0 => "none".into(),
            TyK::Optional(_) => if args[0] == "_" { "x".into() } else { args[0].clone() },
            TyK::Nom(d, _) if self.d.ty(d).kind == TypeKind::Class => {
                let c = self.leaves(d).map_or(d, |l| l[i]);
                format!("{}()", self.d.ty(c).name)
            }
            TyK::Nom(d, _) => {
                let name = self.d.ty(d).variants.get(i).map_or(&self.d.ty(d).name, |v| &v.name.name);
                if args.iter().all(|a| a == "_") { name.to_string() } else { format!("{name}({})", args.join(", ")) }
            }
            _ => format!("({})", args.join(", ")),
        }
    }

    /// True when the cases had to be complete.
    fn report_missing(&mut self, rows: &[Vec<Pat>], ty: Ty, span: Span) -> bool {
        let required = match self.t.get(ty) {
            TyK::Bool | TyK::Optional(_) => true,
            // `case dict():` and `case 1:` of a `Json` are no variants.
            TyK::Nom(d, _) => self.d.ty(d).kind == TypeKind::Enum && !rows.iter().any(|r| matches!(r[0], Pat::Con(Con::Literal(_), _))),
            _ => false,
        };
        if !required {
            return false;
        }
        let inner = match self.t.get(ty) {
            TyK::Optional(t) => t,
            _ => ty,
        };
        let kinds = match self.t.get(inner) {
            TyK::Bool => Some(true),
            // `class Color(Enum)` has `__of__`, which finds the member with a value.
            TyK::Nom(d, _) if self.d.ty(d).kind == TypeKind::Enum => Some(self.d.ty(d).methods.contains_key("__of__")),
            _ => None,
        };
        // In Python the program goes on behind a `match` without a fitting case. Only an `enum` is there to have them all.
        let lenient = !self.strict && !self.cxr().env.is_std && kinds != Some(false);
        let cases: Vec<String> = self.missing(rows, &[ty], &mut { MATCH_WORK }).into_iter().map(|w| format!("`{}`", w[0])).collect();
        if lenient && kinds.is_none() && cases[..] != ["`none`"] {
            return false;
        }
        if cases.is_empty() {
            self.diag(
                Diag::error(
                    span,
                    "this `match` has too many combinations to see whether it covers all of them",
                    "kombinasi `match` (`cocokkan`) ini terlalu banyak untuk diperiksa kelengkapannya",
                )
                .help("add `case _:`", "tambahkan `kasus _:`"),
            );
            return true;
        }
        let more = if cases.len() > 6 { ", ..." } else { "" };
        let list = format!("{}{more}", cases[..cases.len().min(6)].join(", "));
        let (en, id) = (format!("this `match` does not cover {list}"), format!("`match` (`cocokkan`) ini belum mencakup {list}"));
        if lenient {
            self.diag(Diag::warning(span, en, id).help(
                "nothing happens then; if that is meant, write `case _: pass`",
                "jika itu terjadi, tidak ada kasus yang dijalankan; jika memang begitu maksudnya, tulis `kasus _: lewati`",
            ));
            return false;
        }
        self.diag(
            Diag::error(span, en, id)
                .help("add the missing cases or `case _:`", "tambahkan kasus yang kurang atau `kasus _:`"),
        );
        true
    }
}
