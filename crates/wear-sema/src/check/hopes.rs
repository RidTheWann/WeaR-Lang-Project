//! What a test found out about a place, after something may have changed it: a call, a store through
//! another name, the next round of a loop, the later run of a closure.
//!
//! `if self.x is not none: self.log(); self.x.upper()` is what programs do, and it is right as long
//! as `log` leaves the field alone. The place has its declared type again (`y = self.x` may be none),
//! but where only the narrowed type makes sense, the program looks again and stops if it is wrong.
//!
//! An assignment to the place itself in the program text still ends the narrowing.

use super::exprs::{block, not, str_lit, unwrap};
use crate::attr_hooks::{hook, GET, SET};
use super::*;
use crate::scan::Writes;

impl<'a> Checker<'a> {
    /// The path of what an expression reads. Unlike [`Checker::path_of`] it goes through properties,
    /// which run code each time they are read.
    pub(super) fn read_path(&self, e: &TExpr) -> Option<Path> {
        self.path_at(e, true)
    }

    /// The number of the property that a call reads.
    pub(super) fn property(&self, i: InstId, args: &[TExpr]) -> Option<u32> {
        let InstKind::Fn(f) = &self.insts[i.ix()].kind else { return None };
        (args.len() == 1 && self.d.func(*f).marks.getter && f.0 < PROP).then_some(PROP + f.0)
    }

    /// Keeps what is no longer certain in mind. `None` types and exclusions are of no use then.
    pub(super) fn doubt(&mut self, p: Path, ty: Ty) {
        if p.fields.last() == Some(&NOT) || matches!(self.t.get(ty), TyK::Optional(_) | TyK::NoneT) {
            return;
        }
        let f = self.flow();
        f.doubts.retain(|n| n.0 != p);
        f.doubts.push((p, ty));
    }

    /// Moves everything known that does not pass `sure` to the doubts.
    pub(super) fn doubt_unless(&mut self, sure: impl Fn(&Self, &Path) -> bool) {
        let narrow = std::mem::take(&mut self.flow().narrow);
        for (p, ty) in narrow {
            if sure(self, &p) {
                self.flow().narrow.push((p, ty));
            } else {
                self.doubt(p, ty);
            }
        }
    }

    /// The type that a test found for the value that `e` reads, when it is in doubt since then.
    pub(super) fn hope(&self, e: &TExpr) -> Option<Ty> {
        let doubts = &self.cxr().flow.doubts;
        if doubts.is_empty() {
            return None;
        }
        let p = self.read_path(e)?;
        doubts.iter().find(|n| n.0 == p).map(|n| n.1)
    }

    /// `y = self.x`: what holds for the value holds for the variable.
    pub(super) fn pass_hope(&mut self, place: &TExpr, hope: Option<Ty>) {
        if let (Some(ty), Some(p)) = (hope, self.path_of(place)) {
            if !self.cxr().flow.narrow.iter().any(|n| n.0 == p) {
                self.doubt(p, ty);
            }
        }
    }

    /// `e` with the type that a test found out, tested again. For places where `e` is of no use otherwise.
    pub(super) fn hoped(&mut self, e: TExpr) -> TExpr {
        match self.hope(&e) {
            Some(ty) => self.look_again(e, ty),
            None => e,
        }
    }

    pub(super) fn look_again(&mut self, e: TExpr, ty: Ty) -> TExpr {
        let span = e.span;
        let mut e = e;
        if let TyK::Optional(t) = self.t.get(e.ty) {
            e = unwrap(e, t, true);
        }
        if self.is_class(ty) && self.is_class(e.ty) && self.t.zonk(e.ty) != self.t.zonk(ty) {
            e = TExpr::new(TK::DowncastChecked(e.boxed()), ty, span);
        }
        e
    }

    /// The same if `e` has an optional type.
    pub(super) fn hoped_value(&mut self, e: TExpr) -> TExpr {
        if matches!(self.t.get(e.ty), TyK::Optional(_)) { self.hoped(e) } else { e }
    }

    /// The same if `e` may be none, or has a class without the member `name`.
    pub(super) fn hoped_object(&mut self, e: TExpr, name: &str) -> TExpr {
        if self.cxr().flow.doubts.is_empty() {
            return self.of_subclass(e, name);
        }
        let ty = self.concrete(e.ty);
        let lacks = match self.t.get(ty) {
            TyK::Optional(_) => true,
            TyK::Nom(..) if self.is_class(ty) => self.find_method(ty, name, None).is_none() && self.field(ty, name).is_none(),
            _ => false,
        };
        let e = if lacks { self.hoped(e) } else { e };
        self.of_subclass(e, name)
    }

    /// `shapes[2].side = 5` where one subclass of `Shape` has a `side`: the running program tests that it is one.
    fn of_subclass(&mut self, e: TExpr, name: &str) -> TExpr {
        let ty = self.concrete(e.ty);
        let TyK::Nom(d, _) = self.t.get(ty) else { return e };
        if self.d.ty(d).children.is_empty() || !self.is_class(ty) || self.cxr().env.is_std || name.starts_with("__") {
            return e;
        }
        let known = |s: &mut Self, n: &str| s.find_method(ty, n, None).is_some();
        let is_const = std::iter::successors(Some(d), |c| self.d.ty(*c).base_decl).any(|c| self.d.ty(c).consts.iter().any(|x| &*x.0 == name));
        if self.field(ty, name).is_some() || is_const || known(self, name) || known(self, &format!("{}{name}", crate::implied::GET)) {
            return e;
        }
        if known(self, &hook(GET, name)) || known(self, &hook(SET, name)) || matches!(e.kind, TK::Error) || self.is_mistake(&e) {
            return e;
        }
        let mut found = vec![];
        let mut todo = self.d.real_children(d);
        while let Some(c) = todo.pop() {
            if !self.d.has_member(c, name) {
                todo.extend(self.d.real_children(c));
            } else if !found.contains(&c) {
                found.push(c);
            }
        }
        let [c] = found[..] else { return e };
        if !self.d.ty(c).generics.is_empty() {
            return e;
        }
        let span = e.span;
        let (class, shown) = (self.d.ty(c).name.clone(), self.show(ty));
        self.diag(
            Diag::warning(
                span,
                format!("only a `{class}` has `{name}`, not every `{shown}`: other objects raise an AttributeError here"),
                format!("hanya `{class}` yang punya `{name}`, tidak semua `{shown}`: objek lain melempar AttributeError di sini"),
            )
            .help(
                format!("test with `isinstance(x, {class})` first, or define it in `{shown}`"),
                format!("periksa dulu dengan `isinstance(x, {class})`, atau definisikan di `{shown}`"),
            ),
        );
        let to = self.t.mk(TyK::Nom(c, Rc::from([])));
        let path = self.test_path(&e);
        let mut out = vec![];
        let r = if e.is_simple() {
            e
        } else {
            let (st, r) = self.temp("o", e);
            out.push(st);
            r
        };
        let kind = TExpr::new(TK::TypeName(r.clone().boxed()), STR, span);
        let text = [str_lit("'", span), kind, str_lit(&format!("' object has no attribute '{name}'"), span)];
        let text = TExpr::new(TK::Concat(text.into()), STR, span);
        let stop = self.prelude_call("__raise_attribute", vec![text], span);
        let test = not(TExpr::new(TK::IsInstance(r.clone().boxed(), to), BOOL, span));
        out.push(TStmt { kind: TS::If(test, vec![TStmt { kind: TS::Expr(TExpr { ty: NEVER, ..stop }), span }], vec![]), span });
        // From here on it is one.
        if let Some(p) = path {
            self.set_narrow(p, to);
        }
        block(out, TExpr::new(TK::Downcast(r.boxed()), to, span))
    }

    /// The program assigns one of the fields on the way to this place in `w`.
    pub(super) fn assigns_part(&mut self, p: &Path, w: &Writes) -> bool {
        let mut ty = match p.root {
            Root::Var(v) => self.cxr().vars[v.ix()].ty,
            Root::Glob(g) => self.globals[g.ix()].ty,
        };
        for f in &p.fields {
            if let TyK::Optional(t) = self.t.get(ty) {
                ty = t;
            }
            let i = *f & !FIXED;
            let Some((name, next)) = self.fields(ty).into_iter().nth(i as usize) else { return false };
            if w.attrs.contains(&name) {
                return true;
            }
            ty = next;
        }
        false
    }
}
