//! What a test found out about a place, after something may have changed it: a call, a store through
//! another name, the next round of a loop, the later run of a closure.
//!
//! `if self.x is not none: self.log(); self.x.upper()` is what programs do, and it is right as long
//! as `log` leaves the field alone. The place has its declared type again (`y = self.x` may be none),
//! but where only the narrowed type makes sense, the program looks again and stops if it is wrong.
//!
//! An assignment to the place itself in the program text still ends the narrowing.

use super::exprs::{and, block, is_none, not, str_lit, unwrap};
use crate::attr_hooks::{hook, GET, SET};
use super::*;
use crate::late_fields::defined_below;
use crate::scan::Writes;

/// What the program does with a value, for the error that Python raises if it is none.
pub(super) enum Use {
    Attr(Name),
    /// `x.name = value`
    SetAttr(Name),
    /// A field without a value, with the name of the class
    Unset(String, Name),
    Item,
    Store,
    Walk,
    Unpack,
    Call,
    Other(String),
}

impl Use {
    /// `len(x)`, `sorted(x)`
    pub(super) fn of_function(name: &str) -> Use {
        match name {
            "len" => Use::Other("object of type 'NoneType' has no len()".into()),
            "abs" => Use::Other("bad operand type for abs(): 'NoneType'".into()),
            "round" => Use::Other("type NoneType doesn't define __round__ method".into()),
            "ord" => Use::Other("ord() expected string of length 1, but NoneType found".into()),
            "next" => Use::Other("'NoneType' object is not an iterator".into()),
            "divmod" | "pow" => Use::Other(format!("unsupported operand type(s) for {name}(): 'NoneType'")),
            _ => Use::Walk,
        }
    }

    fn error(&self) -> (&'static str, String) {
        let none = "'NoneType' object";
        let text = match self {
            Use::Attr(n) | Use::SetAttr(n) => return ("AttributeError", format!("{none} has no attribute '{n}'")),
            Use::Unset(class, n) => return ("AttributeError", format!("'{class}' object has no attribute '{n}'")),
            Use::Item => format!("{none} is not subscriptable"),
            Use::Store => format!("{none} does not support item assignment"),
            Use::Walk => format!("{none} is not iterable"),
            Use::Unpack => "cannot unpack non-iterable NoneType object".into(),
            Use::Call => format!("{none} is not callable"),
            Use::Other(text) => text.clone(),
        };
        ("TypeError", text)
    }
}

/// Part of the warnings about values that may be none: a program that never tests them has many.
pub const MAY_BE_NONE: &str = "may be none here";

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
        if p.fields.last() == Some(&NOT) || matches!(self.t.kind_ref(ty), TyK::Optional(_) | TyK::NoneT) {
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
        if let &TyK::Optional(t) = self.t.kind_ref(e.ty) {
            e = unwrap(e, t, true);
        }
        if self.is_class(ty) && self.is_class(e.ty) && self.t.zonk(e.ty) != self.t.zonk(ty) {
            e = TExpr::new(TK::DowncastChecked(e.boxed()), ty, span);
        }
        e
    }

    /// The same if `e` has an optional type.
    pub(super) fn hoped_value(&mut self, e: TExpr) -> TExpr {
        if matches!(self.t.kind_ref(e.ty), TyK::Optional(_)) { self.hoped(e) } else { self.settled(e) }
    }

    /// `e` where none is of no use. A program that did not test it before stops as in Python, with an error that it can
    /// catch, and the compiler says so; with `--strict` the value stays as it is, which the caller rejects.
    pub(super) fn needed(&mut self, e: TExpr, how: Use) -> TExpr {
        let e = self.hoped_value(e);
        let ty = self.concrete(e.ty);
        let &TyK::Optional(t) = self.t.kind_ref(ty) else { return e };
        if !self.lenient() {
            return e;
        }
        self.warn_none(&e, &how);
        self.or_raise(e, t, &how)
    }

    /// Code of the library is lenient where the program gave it a value that may be none.
    pub(super) fn lenient(&self) -> bool {
        let inst = &self.insts[self.cxr().inst.ix()];
        !self.strict && (!self.cxr().env.is_std || inst.params.iter().any(|t| self.holds_none(*t)))
    }

    /// The function that is being checked got a value of any kind: `next(ages, row["name"])`.
    pub(super) fn got_any(&self) -> bool {
        let inst = &self.insts[self.cxr().inst.ix()];
        inst.params.iter().any(|t| match self.t.get(*t) {
            TyK::Tuple(ts) => ts.iter().any(|t| self.is_json(*t)),
            _ => self.is_json(*t),
        })
    }

    fn holds_none(&self, t: Ty) -> bool {
        match self.t.kind_ref(t) {
            TyK::Optional(_) => true,
            TyK::List(a) | TyK::Set(a) => self.holds_none(*a),
            TyK::Dict(a, b) => self.holds_none(*a) || self.holds_none(*b),
            TyK::Tuple(ts) | TyK::Nom(_, ts) => ts.iter().any(|t| self.holds_none(*t)),
            _ => false,
        }
    }

    /// What a decorated local function that calls itself is, see `decorate.rs::is_early`
    pub(super) fn is_slot(&mut self, e: &TExpr) -> bool {
        let e = if let TK::Index(list, ..) = &e.kind { list } else { e };
        self.place_text(e).is_some_and(|p| crate::decorate::is_slot(&p))
    }

    pub(super) fn warn_none(&mut self, e: &TExpr, how: &Use) {
        let shown = self.show(e.ty);
        let place = self.place_text(e);
        if self.is_slot(e) {
            return;
        }
        let (class, _) = how.error();
        let (en, id) = match &place {
            Some(p) => (format!("`{p}` {MAY_BE_NONE} (`{shown}`)"), format!("`{p}` mungkin kosong di sini (`{shown}`)")),
            None => (format!("this value {MAY_BE_NONE} (`{shown}`)"), format!("nilai ini mungkin kosong di sini (`{shown}`)")),
        };
        let what = place.as_deref().unwrap_or("x");
        let (other, lain) = match how {
            Use::Attr(n) => (format!("`{what}?.{n}`"), format!("`{what}?.{n}`")),
            _ => (format!("`{what} ?? default`"), format!("`{what} ?? bawaan`")),
        };
        self.diag(Diag::warning(e.span, en, id).help(
            format!("then this raises {class}; test it first with `if {what} is not None:`, or use {other}"),
            format!("jika kosong, ini menimbulkan {class}; periksa dulu dengan `jika {what} bukan kosong:`, atau pakai {lain}"),
        ));
    }

    /// The value in `e`, or an error if there is none.
    pub(super) fn or_raise(&mut self, e: TExpr, t: Ty, how: &Use) -> TExpr {
        let span = e.span;
        let path = self.path_of(&e);
        let of_struct = matches!(self.t.kind_ref(t), &TyK::Nom(d, _) if self.d.ty(d).kind == TypeKind::Struct);
        let out = if of_struct && matches!(how, Use::SetAttr(_)) && self.is_place(&e) {
            // `line.start.x = 1` changes the struct where it is.
            unwrap(e, t, true)
        } else {
            let (class, text) = how.error();
            let mut ss = vec![];
            let e = self.hold(e, &mut ss);
            let error = self.construct_std(class, vec![str_lit(&text, span)], span);
            ss.push(TStmt { kind: TS::If(is_none(e.clone()), vec![TStmt { kind: TS::Raise(error), span }], vec![]), span });
            block(ss, unwrap(e, t, false))
        };
        if let Some(p) = path {
            self.set_narrow(p, t);
        }
        out
    }

    /// The field that gets its first value outside `__init__`, see `late_fields.rs`.
    pub(super) fn late_field(&mut self, of: Ty, index: u32) -> Option<(DeclId, Name)> {
        let of = self.concrete(of);
        if !matches!(self.t.kind_ref(of), TyK::Nom(..)) {
            return None;
        }
        let (owner, own) = self.field_decl(of, index)?;
        let &TyK::Nom(d, _) = self.t.kind_ref(owner) else { return None };
        self.d.ty(d).fields.get(own).filter(|f| f.late).map(|f| (d, f.name.clone()))
    }

    /// Reads a field that may have no value yet.
    pub(super) fn late_read(&mut self, place: TExpr) -> TExpr {
        let TK::Field(o, i) = &place.kind else { return place };
        let (TyK::Optional(t), of, i) = (self.t.get(place.ty), o.ty, *i) else { return place };
        let Some(f) = self.late_field(of, i).filter(|f| !self.late_none.contains(f)) else { return place };
        if matches!(self.t.kind_ref(t), &TyK::Nom(d, _) if self.d.ty(d).kind == TypeKind::Struct) {
            // `self.pos.x = 1` changes the struct where it is.
            return unwrap(place, t, true);
        }
        let how = Use::Unset(self.python_name(of), crate::attr_props::shown(&f.1).into());
        self.or_raise(place, t, &how)
    }

    /// `node.seen = True`, where the class of `node` has no such field: everything starts again with one.
    pub(super) fn make_field(&mut self, of: Ty, name: &ast::Ident) -> bool {
        let of = self.concrete(of);
        let &TyK::Nom(d, _) = self.t.kind_ref(of) else { return false };
        let t = self.d.ty(d);
        let open = !self.strict && t.kind == TypeKind::Class && !t.frozen && !self.is_std_mod(t.module) && !self.cxr().env.is_std;
        if !open || self.field(of, &name.name).is_some() || self.find_method(of, &name.name, None).is_some() {
            return false;
        }
        if self.outside.iter().any(|o| o.0 == d && o.1 == name.name) || self.misspelt_init(of).is_some() || defined_below(&self.d, d, &name.name) {
            return false;
        }
        self.outside.push((d, name.name.clone(), name.span));
        self.start_again = true;
        true
    }

    /// `self.job = None`: the field may be none from now on.
    pub(super) fn late_store(&mut self, place: &TExpr, from: Ty) {
        let TK::Field(o, i) = &place.kind else { return };
        if !matches!(self.t.kind_ref(from), TyK::Optional(_) | TyK::NoneT) {
            return;
        }
        let (of, i) = (o.ty, *i);
        if let Some(f) = self.late_field(of, i) {
            if self.late_none.insert(f) {
                self.start_again = true;
            }
        }
    }

    /// Both sides of an operator that takes no none, or an error when one of them is it. None: they are none of this kind.
    pub(super) fn needed_pair(&mut self, a: TExpr, b: TExpr, span: Span, text: impl Fn(&str, &str) -> String) -> Result<(TBlock, TExpr, TExpr), (TExpr, TExpr)> {
        let opt = |s: &Self, x: &TExpr| match s.t.kind_ref(x.ty) {
            TyK::Optional(t) => Some(*t),
            _ => None,
        };
        let (oa, ob) = (opt(self, &a), opt(self, &b));
        if !self.lenient() || oa.is_none() && ob.is_none() {
            return Err((a, b));
        }
        let (na, nb) = (self.python_name(a.ty), self.python_name(b.ty));
        let mut ss = vec![];
        // Python evaluates both sides before it looks at them.
        let a = if oa.is_some() { self.hold(a, &mut ss) } else { a };
        let b = if oa.is_some() { self.hold(b, &mut ss) } else { b };
        let side = |s: &mut Self, x: TExpr, t: Option<Ty>, text: String| match t {
            Some(t) => {
                let how = Use::Other(text);
                let at = TExpr { span: if x.span == span { span } else { x.span }, ..x };
                s.warn_none(&at, &how);
                s.or_raise(at, t, &how)
            }
            None => x,
        };
        if oa.is_some() && ob.is_some() {
            let error = self.construct_std("TypeError", vec![str_lit(&text("NoneType", "NoneType"), span)], span);
            let both = and(is_none(a.clone()), is_none(b.clone()));
            ss.push(TStmt { kind: TS::If(both, vec![TStmt { kind: TS::Raise(error), span }], vec![]), span });
        }
        let a = side(self, a, oa, text("NoneType", &nb));
        let b = side(self, b, ob, text(&na, "NoneType"));
        Ok((ss, a, b))
    }

    /// The same if `e` may be none, or has a class without the member `name`.
    pub(super) fn needed_object(&mut self, e: TExpr, how: Use) -> TExpr {
        let (Use::Attr(name) | Use::SetAttr(name)) = &how else { return e };
        let name = name.clone();
        let store = matches!(how, Use::SetAttr(_));
        let e = self.hoped_object(e, &name);
        let e = if matches!(self.t.kind_ref(e.ty), TyK::Optional(_)) { self.needed(e, how) } else { e };
        // Any object can get a new field.
        let gets_field = |s: &Self| matches!(s.t.kind_ref(e.ty), &TyK::Nom(d, _) if !defined_below(&s.d, d, &name));
        if self.strict || store && gets_field(self) { e } else { self.of_subclass(e, &name) }
    }

    fn hoped_object(&mut self, e: TExpr, name: &str) -> TExpr {
        if self.cxr().flow.doubts.is_empty() {
            return e;
        }
        let ty = self.concrete(e.ty);
        let lacks = match self.t.get(ty) {
            TyK::Optional(_) => true,
            TyK::Nom(..) if self.is_class(ty) => self.find_method(ty, name, None).is_none() && self.field(ty, name).is_none(),
            _ => false,
        };
        if lacks { self.hoped(e) } else { e }
    }

    /// `shapes[2].side = 5` where one subclass of `Shape` has a `side`: the running program tests that it is one.
    fn of_subclass(&mut self, e: TExpr, name: &str) -> TExpr {
        let ty = self.concrete(e.ty);
        let &TyK::Nom(d, _) = self.t.kind_ref(ty) else { return e };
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
            if let &TyK::Optional(t) = self.t.kind_ref(ty) {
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
