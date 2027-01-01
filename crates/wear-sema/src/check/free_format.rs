//! `ROW.format(a, b)` and `ROW % (a, b)`, where the format does not stand in front of the dot or the `%`. A name that
//! gets one text in the whole file stands for this text, and the compiler reads the format as always. Any other
//! format is read when the program runs: every value comes to the library as a function that gives its text, so that
//! it keeps its own type.

use super::calls::*;
use super::exprs::*;
use super::hopes::Use;
use super::*;
use crate::scan;
use wear_syntax::ast::{Expr, ExprKind, LambdaBody, Stmt, StmtKind};

/// How often the names of a file get a value, and the texts among these values by the place of their name.
#[derive(Default)]
struct Texts {
    count: HashMap<Name, usize>,
    at: Vec<(Name, Span, Name)>,
    /// `config.ROW = ...`
    attrs: HashSet<Name>,
}

/// The text that an expression without names stands for
fn literal(e: &Expr) -> Option<Name> {
    match &e.kind {
        ExprKind::Str(s) => Some(s.clone()),
        ExprKind::Binary(ast::BinOp::Add, a, b) => Some(format!("{}{}", literal(a)?, literal(b)?).into()),
        ExprKind::Binary(ast::BinOp::Mul, a, n) => match n.kind {
            ExprKind::Int(n) if (0..1000).contains(&n) => Some(literal(a)?.repeat(n as usize).into()),
            _ => None,
        },
        _ => None,
    }
}

impl Texts {
    fn name(&mut self, n: &Name) {
        *self.count.entry(n.clone()).or_default() += 1;
    }

    fn target(&mut self, t: &Expr) {
        match &t.kind {
            ExprKind::Name(n) => self.name(n),
            ExprKind::Attr { name, .. } => drop(self.attrs.insert(name.name.clone())),
            ExprKind::Tuple(ts) | ExprKind::List(ts) => ts.iter().for_each(|t| self.target(t)),
            ExprKind::Star(t) => self.target(t),
            _ => {}
        }
    }

    fn gets(&mut self, t: &Expr, value: &Expr) {
        self.target(t);
        if let (ExprKind::Name(n), Some(text)) = (&t.kind, literal(value)) {
            self.at.push((n.clone(), t.span, text));
        }
    }

    fn expr(&mut self, e: &Expr) {
        match &e.kind {
            ExprKind::Walrus { name, .. } => self.name(&name.name),
            ExprKind::Lambda { body: LambdaBody::Block(b), .. } => self.block(b),
            _ => {}
        }
        scan::each_child(e, &mut |c| self.expr(c));
    }

    fn block(&mut self, b: &[Stmt]) {
        for s in b {
            match &s.kind {
                StmtKind::Assign { targets, value } => targets.iter().for_each(|t| self.gets(t, value)),
                StmtKind::Decl { target, value: Some(v), .. } => self.gets(target, v),
                StmtKind::Decl { target, .. } | StmtKind::AugAssign { target, .. } | StmtKind::For { target, .. } | StmtKind::Del(target) => self.target(target),
                StmtKind::Match { arms, .. } => {
                    let mut names = vec![];
                    arms.iter().flat_map(|a| &a.patterns).for_each(|p| scan::pattern_names(p, &mut names));
                    names.iter().for_each(|n| self.name(n));
                }
                StmtKind::Try { handlers, .. } => handlers.iter().filter_map(|h| h.name.as_ref()).for_each(|n| self.name(&n.name)),
                StmtKind::Func(f) => self.block(&f.body),
                StmtKind::Class(c) => c.methods.iter().for_each(|m| self.block(&m.body)),
                _ => {}
            }
            scan::stmt_exprs(s).into_iter().for_each(|e| self.expr(e));
            scan::child_blocks(s).into_iter().for_each(|b| self.block(b));
        }
    }
}

impl<'a> Checker<'a> {
    /// The text of a name that gets no other value; `x`: the name as a value.
    pub(super) fn constant_text(&mut self, e: &Expr, x: &TExpr) -> Option<Name> {
        if let TK::Str(s) = &x.kind {
            return Some(s.clone());
        }
        if self.cxr().env.is_std || !matches!(x.kind, TK::Var(_) | TK::Global(_)) {
            return None;
        }
        let ExprKind::Name(n) = &e.kind else { return None };
        let at = match self.resolve(n) {
            Res::Var(v) => self.cxr().vars[v.ix()].span,
            Res::Entry(en) => self.d.globals[en.var?.ix()].span,
            _ => return None,
        };
        if self.texts.is_none() {
            self.texts = Some(self.only_texts());
        }
        self.texts.as_ref()?.get(&at).cloned()
    }

    /// `x`, or what stands for it in a program that does not test whether this text is none
    pub(super) fn sure_text(&mut self, x: TExpr, how: Use) -> TExpr {
        if matches!(self.kind(x.ty), TyK::Optional(t) if self.t.get(t) == TyK::Str) { self.needed(x, how) } else { x }
    }

    /// `x` in `x.format(...)`, where `x` may be none or a value of any kind
    pub(super) fn as_format(&mut self, x: TExpr) -> TExpr {
        let x = self.sure_text(x, Use::Attr("format".into()));
        let own = |s: &Self| s.d.types.iter().any(|t| t.methods.contains_key("format"));
        if !self.is_json(x.ty) || own(self) {
            return x;
        }
        let span = x.span;
        self.method_call_typed(x, "__str_for", vec![str_lit("format", span)], span)
    }

    /// The places of the names that get one text in their file and nothing else anywhere.
    fn only_texts(&self) -> HashMap<Span, Name> {
        let mut attrs = HashSet::new();
        let mut files = vec![];
        for m in self.loaded.mods.iter().filter(|m| !m.is_std) {
            let mut texts = Texts::default();
            texts.block(&m.ast.body);
            attrs.extend(std::mem::take(&mut texts.attrs));
            files.push(texts);
        }
        let single = |t: Texts| {
            let Texts { count, at, .. } = t;
            at.into_iter().filter(move |(n, ..)| count[n] == 1)
        };
        files.into_iter().flat_map(single).filter(|(n, ..)| !attrs.contains(n)).map(|(_, at, text)| (at, text)).collect()
    }

    /// `text.format(...)` for a text that only the running program knows
    pub(super) fn format_later(&mut self, text: TExpr, args: Vec<CallArg<'a>>, span: Span) -> TExpr {
        let (plain, named): (Vec<_>, Vec<_>) = args.into_iter().partition(|a| a.name.is_none());
        let (rest, named): (Vec<_>, Vec<_>) = named.into_iter().partition(CallArg::is_named_rest);
        let values = if Self::arg_count(&plain).is_some() {
            let values: Vec<_> = plain.iter().map(|a| self.text_of(&a.value, "__field_of", span)).collect();
            self.list_of(values, "__field_of", span)
        } else {
            let xs = self.pack(Self::arg_pieces(plain), None, span);
            self.prelude_call("__fields_of", vec![xs], span)
        };
        let names: Vec<_> = named
            .iter()
            .filter_map(|a| Some((str_lit(&a.name?.name, span), self.text_of(&a.value, "__field_of", span))))
            .collect();
        let mut names = self.names_of(names, "__field_of", span);
        for a in rest {
            let x = self.av(&a.value, None);
            let x = self.as_dict(x, false);
            let more = self.prelude_call("__named_fields", vec![x], span);
            names = self.prelude_call("__both_named", vec![more, names], span);
        }
        self.prelude_call("__fill_fields", vec![text, values, names], span)
    }

    /// `text % right` for a text that only the running program knows
    pub(super) fn percent_later(&mut self, text: TExpr, right: &'a Expr, span: Span) -> TExpr {
        const ONE: &str = "__percent_of";
        let (values, names) = match &right.kind {
            ExprKind::Tuple(xs) if !spread::has_star(xs) => {
                let values = xs.iter().map(|x| self.text_of(&Av::E(x), ONE, span)).collect();
                (self.list_of(values, ONE, span), None)
            }
            // The entries of a dict may have different types. Nothing else can ask for the dict as a whole.
            ExprKind::Dict(kvs) if !kvs.is_empty() && kvs.iter().all(|(k, _)| matches!(k, Some(Expr { kind: ExprKind::Str(_), .. }))) => {
                let mut entries = vec![];
                for (k, v) in kvs {
                    let Some(Expr { kind: ExprKind::Str(k), .. }) = k else { continue };
                    entries.push((str_lit(k, span), self.text_of(&Av::E(v), ONE, span)));
                }
                (self.list_of(vec![], ONE, span), Some(self.names_of(entries, ONE, span)))
            }
            _ => {
                let x = self.value(right, None);
                return self.percent_value(text, x, span);
            }
        };
        self.fill_percents(text, values, names, false, span)
    }

    /// `text % x`; a tuple has the values, a dict has them by their names.
    pub(super) fn percent_value(&mut self, text: TExpr, x: TExpr, span: Span) -> TExpr {
        const ONE: &str = "__percent_of";
        let x = self.plain_tuple(x);
        let ty = self.concrete(x.ty);
        if self.is_json(ty) {
            let (s, x) = self.hoist(x, "v");
            let values = self.method_call_typed(x.clone(), "__percents", vec![], span);
            let names = self.method_call_typed(x, "__percent_names", vec![], span);
            let filled = self.fill_percents(text, values, Some(names), true, span);
            return block(s, filled);
        }
        if self.long_tuple(ty).is_some() {
            let values = self.prelude_call("__percents_of", vec![x], span);
            return self.fill_percents(text, values, None, false, span);
        }
        let (s, x) = self.hoist(x, "v");
        let filled = match self.t.get(ty) {
            TyK::Error => return TExpr::error(span),
            TyK::Tuple(ts) => {
                let part = |(i, t): (usize, &Ty)| TExpr::new(TK::TupleField(x.clone().boxed(), i as u32), *t, x.span);
                let parts: Vec<_> = ts.iter().enumerate().map(part).collect();
                let values = parts.into_iter().map(|x| self.prelude_call(ONE, vec![x], span)).collect();
                let values = self.list_of(values, ONE, span);
                self.fill_percents(text, values, None, false, span)
            }
            _ => {
                let one = self.prelude_call(ONE, vec![x.clone()], span);
                let values = self.list_of(vec![one], ONE, span);
                let d = self.as_dict(x, false);
                let names = matches!(self.kind(d.ty), TyK::Dict(..)).then(|| self.prelude_call("__named_percents", vec![d], span));
                let loose = names.is_some() || matches!(self.t.get(ty), TyK::List(_));
                self.fill_percents(text, values, names, loose, span)
            }
        };
        block(s, filled)
    }

    fn fill_percents(&mut self, text: TExpr, values: TExpr, names: Option<TExpr>, loose: bool, span: Span) -> TExpr {
        let loose = TExpr::new(TK::Bool(loose || names.is_some()), BOOL, span);
        let names = names.unwrap_or_else(|| TExpr::new(TK::None, NONE_T, span));
        self.prelude_call("__fill_percents", vec![text, values, names, loose], span)
    }

    /// The function of the library that gives the text of a value
    fn text_of(&mut self, x: &Av<'a>, make: &str, span: Span) -> TExpr {
        let x = self.av(x, None);
        let x = self.require_value(x);
        if matches!(x.kind, TK::Error) { x } else { self.prelude_call(make, vec![x], span) }
    }

    /// The type of what `make` gives
    fn shower(&mut self, make: &str, span: Span) -> Ty {
        self.prelude_call(make, vec![int_lit(0, span)], span).ty
    }

    fn list_of(&mut self, xs: Vec<TExpr>, make: &str, span: Span) -> TExpr {
        let t = self.shower(make, span);
        let ty = self.t.list(t);
        TExpr::new(TK::ListLit(xs), ty, span)
    }

    fn names_of(&mut self, entries: Vec<(TExpr, TExpr)>, make: &str, span: Span) -> TExpr {
        let t = self.shower(make, span);
        let ty = self.t.dict(STR, t);
        TExpr::new(TK::DictLit(entries), ty, span)
    }
}
