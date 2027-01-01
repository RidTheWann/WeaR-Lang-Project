//! Variables that may have no value yet, as in Python:
//!
//! ```python
//! for line in lines: ...
//! return line          # UnboundLocalError if there are no lines
//! ```
//!
//! The compiler warns, and a hidden variable remembers whether one of the assignments has run.
//! With `--strict`, or where no assignment comes before the use, it stays an error.

use super::exprs::{block, not, str_lit, Res};
use super::{Checker, LamState, Root, VarId, VarKind};
use crate::decls::{Entry, GlobId};
use crate::tir::*;
use crate::ty::{Ty, BOOL};
use wear_syntax::source::Span;

/// A variable whose value is tested when it is read.
#[derive(Clone, Copy)]
pub struct Tested {
    root: Root,
    /// True as soon as it has a value.
    set: VarId,
    owner: Option<LamId>,
}

fn st(kind: TS, span: Span) -> TStmt {
    TStmt { kind, span }
}

impl<'a> Checker<'a> {
    /// The variable that says whether `v` has a value, if the program may run without that being certain.
    pub(super) fn may_be_unset(&mut self, v: VarId, span: Span) -> Option<VarId> {
        let at = self.cxr().vars[v.ix()].span;
        (self.is_own(v) && self.runs_unset(at, span)).then(|| self.tested(Root::Var(v), span))
    }

    /// A variable of the function being checked, and not of one around it.
    fn is_own(&self, v: VarId) -> bool {
        let info = &self.cxr().vars[v.ix()];
        let here = self.cxr().env.frames.last().is_some_and(|f| f.lambda == info.owner);
        here && info.def.is_none() && !matches!(info.kind, VarKind::Temp | VarKind::Const)
    }

    pub(super) fn may_be_unset_global(&mut self, g: GlobId, span: Span) -> Option<VarId> {
        let at = self.d.globals[g.ix()].span;
        self.runs_unset(at, span).then(|| self.tested(Root::Glob(g), span))
    }

    /// `del x` may have run.
    pub(super) fn forget_value(&mut self, name: &str) {
        match self.resolve(name) {
            Res::Var(v) => self.flow().unset_var(v),
            Res::Entry(Entry { var: Some(g), .. }) => self.flow().unset_glob(g),
            _ => {}
        }
    }

    /// `del x`: from here on `x` has no value.
    pub(super) fn del_var(&mut self, name: &str, span: Span) -> Option<TBlock> {
        let mut out = vec![];
        let place = match self.resolve(name) {
            Res::Var(v) if self.is_own(v) => {
                let old = self.read_var(v, span, true);
                tested_first(old, &mut out);
                self.flow().unset_var(v);
                TExpr::new(TK::Var(v), self.var_ty(v), span)
            }
            Res::Entry(Entry { var: Some(g), .. }) if self.at_top_level(g) && self.globals[g.ix()].literal.is_none() => {
                let old = self.read_global(g, span, true);
                tested_first(old, &mut out);
                self.flow().unset_glob(g);
                TExpr::new(TK::Global(g), self.globals[g.ix()].ty, span)
            }
            _ => return None,
        };
        let zero = TExpr::new(TK::Zero, place.ty, span);
        out.push(st(TS::Assign(place, zero), span));
        Some(out)
    }

    fn runs_unset(&self, at: Span, span: Span) -> bool {
        !self.strict && !self.cxr().env.is_std && at.file == span.file && at.lo < span.lo && !self.only_declared(at)
    }

    fn tested(&mut self, root: Root, span: Span) -> VarId {
        if let Some(t) = self.cxr().tested.iter().find(|t| t.root == root) {
            return t.set;
        }
        let set = self.new_var("set", BOOL, span, VarKind::Temp);
        let owner = self.cxr().vars[set.ix()].owner;
        self.cx().tested.push(Tested { root, set, owner });
        set
    }

    /// `e`, or an error as long as `set` is false.
    pub(super) fn or_unset(&mut self, set: VarId, e: TExpr, name: &str) -> TExpr {
        let span = e.span;
        let name = crate::lasting::default_of(name).map_or(name, |(_, f)| f.split('.').next().unwrap_or(f));
        let (class, text) = match e.kind {
            TK::Global(_) => ("NameError", format!("name '{name}' is not defined")),
            _ => ("UnboundLocalError", format!("cannot access local variable '{name}' where it is not associated with a value")),
        };
        let error = self.construct_std(class, vec![str_lit(&text, span)], span);
        let test = not(TExpr::new(TK::Var(set), BOOL, span));
        block(vec![st(TS::If(test, vec![st(TS::Raise(error), span)], vec![]), span)], e)
    }

    /// Every assignment of a tested variable says that it has a value now.
    pub(super) fn mark_tested(&mut self, body: &mut TBlock) {
        let tested = std::mem::take(&mut self.cx().tested);
        if tested.is_empty() {
            return;
        }
        let mut declared = vec![];
        // `x = 1`, or `del x` without a value.
        let now = |root: Root, value: bool, span: Span| {
            let t = tested.iter().find(|t| t.root == root)?;
            let (set, value) = (TExpr::new(TK::Var(t.set), BOOL, span), TExpr::new(TK::Bool(value), BOOL, span));
            Some(st(TS::Assign(set, value), span))
        };
        let mut mark = |b: &mut TBlock| {
            let mut i = 0;
            while i < b.len() {
                let span = b[i].span;
                let next = match &mut b[i].kind {
                    TS::Assign(p, x) => {
                        let value = !matches!(x.kind, TK::Zero);
                        match p.kind {
                            TK::Var(v) => now(Root::Var(v), value, span),
                            TK::Global(g) => now(Root::Glob(g), value, span),
                            _ => None,
                        }
                    }
                    TS::Let(v, x) => {
                        declared.push(*v);
                        now(Root::Var(*v), x.is_some(), span)
                    }
                    TS::ForRange { var, body, .. } => {
                        declared.push(*var);
                        body.splice(0..0, now(Root::Var(*var), true, span));
                        None
                    }
                    TS::Try { catches, .. } => {
                        for c in catches {
                            let Some(v) = c.var else { continue };
                            declared.push(v);
                            c.body.splice(0..0, now(Root::Var(v), true, span));
                        }
                        None
                    }
                    _ => None,
                };
                i += 1;
                if let Some(s) = next {
                    b.insert(i, s);
                    i += 1;
                }
            }
        };
        each_block(body, &mut mark);
        let lams: Vec<usize> = (self.cxr().first_lam..self.lambdas.len()).filter(|i| self.lambdas[*i].ctx == self.cur).collect();
        for i in &lams {
            if let LamState::Done(b) = &mut self.lambdas[*i].state {
                each_block(b, &mut mark);
            }
        }
        for t in &tested {
            let param = matches!(t.root, Root::Var(v) if self.cxr().vars[v.ix()].kind == VarKind::Param);
            let mut start = vec![];
            let mut declare = |v: VarId, ty: Ty, value: TK| {
                let span = self.cxr().vars[t.set.ix()].span;
                start.push(st(TS::Let(v, Some(TExpr::new(value, ty, span))), span));
            };
            declare(t.set, BOOL, TK::Bool(param));
            if let Root::Var(v) = t.root {
                if !param && !declared.contains(&v) {
                    declare(v, self.var_ty(v), TK::Zero);
                }
            }
            match t.owner {
                None => drop(body.splice(0..0, start)),
                Some(l) => {
                    if let LamState::Done(b) = &mut self.lambdas[l.ix()].state {
                        b.splice(0..0, start);
                    }
                }
            }
        }
    }
}
