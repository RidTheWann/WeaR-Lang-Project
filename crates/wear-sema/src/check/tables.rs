//! Tables of functions that take or give values of different types:
//!
//! ```text
//! steps = [str.strip, lambda s: s.split(), lambda ws: "-".join(ws)]
//! for f in steps: v = f(v)
//! ```
//!
//! The elements of a literal have one type, so the lambdas get the parameters of `str.strip`. If a call then has another
//! value for one of them, or one gives another kind of result, the program is checked once more with these functions as
//! values of any kind, each with types of its own.

use super::*;
use wear_syntax::map::HashSet;
use wear_syntax::ast::{Expr, ExprKind};

/// A function in a literal
pub(super) struct Part {
    /// The literal, or the one around it
    table: Span,
    at: Span,
    ty: Ty,
    /// It may take values of other types when nobody asks for these.
    loose: bool,
}

#[derive(Default)]
pub(super) struct Tables {
    /// The literal that is being checked
    now: Option<Span>,
    parts: Vec<Part>,
    /// Literals with functions that have no common type
    apart: Vec<Span>,
    /// Types of functions that are called with a value, or give one, that is not of their type.
    misfits: Vec<Ty>,
    /// A variable with a type got a value of any kind.
    forced: u32,
    /// The same where the variable could not be made one for values of any kind.
    pub(super) stuck: u32,
    /// Types of functions whose result was forgotten, and of those that are called for a result they do not have.
    silent: Vec<Ty>,
    asked: Vec<Ty>,
}

impl Tables {
    pub(super) fn sizes(&self) -> [usize; 4] {
        [self.parts.len(), self.misfits.len(), self.silent.len(), self.asked.len()]
    }

    pub(super) fn truncate(&mut self, [parts, misfits, silent, asked]: [usize; 4]) {
        self.parts.truncate(parts);
        self.misfits.truncate(misfits);
        self.silent.truncate(silent);
        self.asked.truncate(asked);
    }
}

impl<'a> Checker<'a> {
    /// Checks a literal with `f`. Those inside it belong to the same table.
    pub(super) fn in_table<T>(&mut self, at: Span, f: impl FnOnce(&mut Self) -> T) -> T {
        let around = self.tables.now;
        self.tables.now = around.or(Some(at));
        let x = f(self);
        self.tables.now = around;
        x
    }

    /// `x` is an element of a literal and has the type `ty`.
    pub(super) fn note_part(&mut self, x: &'a Expr, ty: Ty) {
        if self.strict || self.cxr().env.is_std || !matches!(self.t.kind_ref(ty), TyK::Func(..)) {
            return;
        }
        let Some(table) = self.tables.now else { return };
        let loose = self.is_loose(x);
        self.tables.parts.push(Part { table, at: x.span, ty, loose });
    }

    /// Not a function that declares the types of all its parameters
    fn is_loose(&mut self, x: &'a Expr) -> bool {
        match self.def_of(x) {
            Some(d) => d.params.iter().any(|p| p.ty.is_none() && &*p.name.name != "self"),
            None => !matches!(&x.kind, ExprKind::Lambda { params, .. } if !params.is_empty() && params.iter().all(|p| p.ty.is_some())),
        }
    }

    /// The function of the program that `e` names
    pub(super) fn def_of(&mut self, e: &'a Expr) -> Option<&'a ast::FuncDef> {
        let id = match &e.kind {
            ExprKind::Name(n) => match self.resolve(n) {
                super::exprs::Res::Fn(f) => f,
                super::exprs::Res::Var(v) => return self.cxr().vars[v.ix()].def,
                super::exprs::Res::Entry(en) if en.var.is_none() => *en.funcs.first()?,
                _ => return None,
            },
            _ => return None,
        };
        let f = self.d.func(id);
        (!f.is_std).then_some(f.def)
    }

    /// A function value of the type `f` gets a `given` where it takes a `want`.
    pub(super) fn note_wrong_argument(&mut self, f: Ty, given: Ty, want: Ty) {
        if !self.strict && !self.cxr().env.is_std && self.is_misfit(given, want) {
            self.tables.misfits.push(f);
        }
    }

    /// The closure that is being checked gives a `given`, and its type says `ret`.
    pub(super) fn note_wrong_result(&mut self, given: Ty, ret: Ty) {
        if self.strict || self.cxr().env.is_std {
            return;
        }
        let (given, ret) = (self.t.shallow(given), self.t.shallow(ret));
        let none = |s: &Self, t: Ty| matches!(s.t.kind_ref(t), TyK::Unit | TyK::NoneT | TyK::Never | TyK::Error | TyK::Var(_));
        let silent = *self.t.kind_ref(ret) == TyK::Unit && !none(self, given);
        let wrong = match self.t.get(given) {
            TyK::Unit | TyK::NoneT => !none(self, ret) && !matches!(self.t.kind_ref(ret), TyK::Optional(_)) && !self.is_json(ret),
            _ => self.is_misfit(given, ret),
        };
        if !silent && !wrong {
            return;
        }
        let Some(l) = self.frame().lambda else { return };
        let l = &self.lambdas[l.ix()];
        let ty = self.t.func(l.params.clone(), l.ret);
        if silent { self.tables.silent.push(ty) } else { self.tables.misfits.push(ty) }
    }

    /// The result of a function value of the type `f` counts, but the type says that there is none.
    pub(super) fn note_asked(&mut self, f: Ty) {
        if !self.strict && !self.cxr().env.is_std {
            self.tables.asked.push(f);
        }
    }

    /// `v = f(v)` where `v` has been a text and `f` gives a value of any kind. True if the variable takes such values now.
    pub(super) fn grows_to_any(&mut self, given: Ty, to: Ty, why: &Why, span: Span) -> bool {
        let Why::Assign(name) = why else { return false };
        if self.strict || self.cxr().env.is_std || !self.is_json(given) || matches!(self.t.kind_ref(to), TyK::Error | TyK::Var(_)) || self.is_json(to) {
            return false;
        }
        self.tables.forced += 1;
        if self.any_parts.is_empty() {
            return false;
        }
        // The type of a parameter belongs to the callers too.
        let param = matches!(self.resolve(name), super::exprs::Res::Var(v) if self.cxr().vars[v.ix()].kind == VarKind::Param);
        let grows = !param && self.is_inferred(to) && self.widen(given, to, &Why::Element, span);
        self.tables.stuck += u32::from(!grows);
        grows
    }

    /// `v = f(v)` as above, where `v` is a parameter without a type: it needs a variable of its own.
    pub(super) fn note_any_param(&mut self, t: &'a Expr, stuck: u32) {
        if let (ExprKind::Name(n), true) = (&t.kind, self.tables.stuck > stuck) {
            self.own_params.push((self.cxr().env.module, n.clone(), t.span));
        }
    }

    fn is_misfit(&mut self, given: Ty, want: Ty) -> bool {
        let numbers = matches!((self.t.get(given), self.t.get(want)), (TyK::Int(_), TyK::Float(_)));
        !numbers && self.apart(given, want)
    }

    /// Elements of the types `a` and `b` are in one literal, and that is an error.
    pub(super) fn note_odd_parts(&mut self, a: Ty, b: Ty) {
        let functions = [a, b].iter().all(|t| matches!(self.t.kind_ref(*t), TyK::Func(..)));
        if let (Some(table), true) = (self.tables.now, functions) {
            self.tables.apart.push(table);
        }
    }

    /// The functions of this program that would do better as values of any kind.
    pub fn judge_tables(&mut self) -> HashSet<Span> {
        let all = std::mem::take(&mut self.tables);
        // The functions of a table have the same parameters, but perhaps other results.
        let params = |s: &mut Self, t: Ty| match s.t.get(t) {
            TyK::Func(ps, _) => ps.iter().map(|p| s.t.zonk(*p)).collect::<Vec<Ty>>(),
            _ => vec![],
        };
        let types = |s: &mut Self, ts: &[Ty]| -> HashSet<Vec<Ty>> { ts.iter().map(|t| params(s, *t)).collect() };
        let (mut wrong, silent, asked) = (types(self, &all.misfits), types(self, &all.silent), types(self, &all.asked));
        wrong.extend(silent.intersection(&asked).cloned());
        if all.forced > 0 {
            wrong.extend(self.with_mixed_results(&all.parts).into_iter().map(|t| params(self, t)).collect::<Vec<_>>());
        }
        let mut tables: HashSet<Span> = all.parts.iter().filter(|p| p.loose && wrong.contains(&params(self, p.ty))).map(|p| p.table).collect();
        tables.extend(all.apart);
        all.parts.iter().filter(|p| tables.contains(&p.table)).map(|p| p.at).collect()
    }

    /// The functions of tables whose results have no common type
    fn with_mixed_results(&mut self, parts: &[Part]) -> Vec<Ty> {
        let result = |s: &Self, p: &Part| if let &TyK::Func(_, r) = s.t.kind_ref(p.ty) { r } else { ERROR };
        let mut out = vec![];
        for p in parts {
            let first = parts.iter().find(|q| q.table == p.table).map_or(ERROR, |q| result(self, q));
            let own = result(self, p);
            if self.apart(own, first) || self.apart(first, own) {
                out.push(p.ty);
            }
        }
        out
    }
}
