//! Types during inference: interned terms with unification variables, and an undo log so that a
//! function body can be checked again when an int literal turns out to be a float.

use crate::scan::Name;
use wear_syntax::map::{hash_of, HashMap};
use std::rc::Rc;
use wear_ir::{FloatKind, IntKind};
use wear_syntax::source::Span;

/// Index into [`Types`]. Unlike the final `TypeId`, two different ids can mean the same type once
/// variables are bound; compare with `Types::same` or after `zonk`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Ty(pub u32);

/// A class, struct or enum declaration.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct DeclId(pub u32);

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum TyK {
    /// Type of an expression that was already reported; compatible with everything.
    Error,
    /// Type of `panic(...)` and other calls that never return.
    Never,
    /// Type of the literal `none` before it meets another type.
    NoneT,
    Var(u32),
    Unit,
    Bool,
    Int(IntKind),
    Float(FloatKind),
    Str,
    List(Ty),
    Dict(Ty, Ty),
    Set(Ty),
    Tuple(Rc<[Ty]>),
    /// The arguments in a `**options` that is only handed on. No value of the program has this type.
    Named(Rc<[Name]>, Rc<[Ty]>),
    Optional(Ty),
    Func(Rc<[Ty]>, Ty),
    Nom(DeclId, Rc<[Ty]>),
    /// Storage type of `weak C`; reading it gives `C?`.
    Weak(Ty),
    /// What a generator hands over per call: its next element, or the information that there is
    /// none. Never the type of a value of the program.
    Step(Ty),
    Ptr,
    JsVal,
}

/// Who has to be checked again when a literal must become a float.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Owner {
    /// Function instance (index into the checker's instance table).
    Inst(u32),
    /// The literal initialises a global or a field, so every function may have used it.
    Program,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Origin {
    pub span: Span,
    pub owner: Owner,
}

#[derive(Clone, Debug)]
pub struct VarData {
    pub bound: Option<Ty>,
    /// Non-empty for variables that stand for the type of int literals.
    pub origins: Vec<Origin>,
    /// Met a value whose type was put off (`Types::loose`): what is found out about it afterwards
    /// may differ from what the missing type would have said.
    pub vague: bool,
}

/// A type taken out of one round of checking to be used in the next one. Variables in it are only
/// names: those of literals are listed, all others were unknown.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Known {
    pub ty: Ty,
    pub lits: Vec<(u32, Vec<Origin>)>,
    /// Some part is unknown.
    pub open: bool,
    pub vague: bool,
}

enum Undo {
    Bind(u32),
    Rebind(u32, Option<Ty>),
    Vague(u32),
    Origins(u32, Vec<Origin>),
    /// Origins were added at the end; the old number of them.
    Joined(u32, usize),
}

/// What is known about a term for ever.
#[derive(Clone, Copy)]
struct Shape {
    /// No variable is written in it, and it is in its simplest form: `zonk` changes nothing.
    plain: bool,
    /// Some part is an error.
    error: bool,
}

pub struct Types {
    terms: Vec<TyK>,
    shapes: Vec<Shape>,
    /// Finds a term by its hash: the numbers of the terms plus one, 0 for free places.
    ids: Vec<u32>,
    /// The term of each variable.
    var_terms: Vec<Ty>,
    pub vars: Vec<VarData>,
    trail: Vec<Undo>,
    /// Literal types that were fixed as int too early.
    pub restarts: Vec<Origin>,
    /// Literals that must be a `Json`, and parameters that must be a complex number.
    pub dynamic: Vec<Origin>,
    pub decl_names: Vec<wear_syntax::name::Name>,
    /// Some use was put off, so everything is checked again: `ERROR` stands for a type that is not
    /// known yet and must not spoil the variables it meets.
    pub loose: bool,
}

pub const ERROR: Ty = Ty(0);
pub const NEVER: Ty = Ty(1);
pub const NONE_T: Ty = Ty(2);
pub const UNIT: Ty = Ty(3);
pub const BOOL: Ty = Ty(4);
pub const INT: Ty = Ty(5);
pub const FLOAT: Ty = Ty(6);
pub const STR: Ty = Ty(7);
pub const F32: Ty = Ty(8);
pub const PTR: Ty = Ty(9);
pub const JSVAL: Ty = Ty(10);

impl Types {
    /// Forgets all variables. The types stay valid, for the next pass over the program.
    /// All `T` for which there has been a `d[T]`, in earlier passes, too. Those with variables do not count.
    pub fn arguments_of(&self, d: DeclId) -> Vec<Ty> {
        let argument = |k: &TyK| match k {
            TyK::Nom(n, args) if *n == d => args.first().copied().filter(|t| self.is_closed(*t)),
            _ => None,
        };
        self.terms.iter().filter_map(argument).collect()
    }

    /// All `d[...]` that there have been, in earlier passes, too. Those with variables do not count.
    pub fn instances_of(&self, d: DeclId) -> Vec<Ty> {
        let all = (0..self.terms.len() as u32).map(Ty);
        all.filter(|t| matches!(&self.terms[t.0 as usize], TyK::Nom(n, _) if *n == d) && self.is_closed(*t)).collect()
    }

    /// How many different types there have been.
    pub fn count(&self) -> usize {
        self.terms.len()
    }

    /// No variable is written in it, bound or not.
    fn is_closed(&self, t: Ty) -> bool {
        match &self.terms[t.0 as usize] {
            TyK::Var(_) | TyK::Error => false,
            TyK::List(a) | TyK::Set(a) | TyK::Optional(a) | TyK::Weak(a) | TyK::Step(a) => self.is_closed(*a),
            TyK::Dict(a, b) => self.is_closed(*a) && self.is_closed(*b),
            TyK::Tuple(ts) | TyK::Nom(_, ts) | TyK::Named(_, ts) => ts.iter().all(|t| self.is_closed(*t)),
            TyK::Func(ps, r) => ps.iter().all(|t| self.is_closed(*t)) && self.is_closed(*r),
            _ => true,
        }
    }

    pub fn restart(&mut self) {
        self.vars.clear();
        self.trail.clear();
        self.restarts.clear();
        self.dynamic.clear();
        self.loose = false;
    }

    pub fn new() -> Self {
        let mut t = Types {
            terms: vec![],
            shapes: vec![],
            ids: vec![0; 1024],
            var_terms: vec![],
            vars: vec![],
            trail: vec![],
            restarts: vec![],
            dynamic: vec![],
            decl_names: vec![],
            loose: false,
        };
        for k in [
            TyK::Error,
            TyK::Never,
            TyK::NoneT,
            TyK::Unit,
            TyK::Bool,
            TyK::Int(IntKind::I64),
            TyK::Float(FloatKind::F64),
            TyK::Str,
            TyK::Float(FloatKind::F32),
            TyK::Ptr,
            TyK::JsVal,
        ] {
            t.mk(k);
        }
        t
    }

    pub fn mk(&mut self, k: TyK) -> Ty {
        if let TyK::Var(v) = k {
            return self.var(v);
        }
        let mask = self.ids.len() - 1;
        let mut at = hash_of(&k) as usize & mask;
        while let Some(t) = self.ids[at].checked_sub(1) {
            if self.terms[t as usize] == k {
                return Ty(t);
            }
            at = (at + 1) & mask;
        }
        let t = self.add(k);
        self.ids[at] = t.0 + 1;
        // At most half of the places are in use.
        if (self.terms.len() - self.var_terms.len()) * 2 > self.ids.len() {
            self.grow();
        }
        t
    }

    fn var(&mut self, v: u32) -> Ty {
        while self.var_terms.len() <= v as usize {
            let t = self.add(TyK::Var(self.var_terms.len() as u32));
            self.var_terms.push(t);
        }
        self.var_terms[v as usize]
    }

    fn add(&mut self, k: TyK) -> Ty {
        let of = |t: &Ty| self.shapes[t.0 as usize];
        let both = |a: Shape, b: Shape| Shape { plain: a.plain && b.plain, error: a.error || b.error };
        let all = |ts: &[Ty]| ts.iter().map(of).fold(Shape { plain: true, error: false }, both);
        let shape = match &k {
            TyK::Var(_) => Shape { plain: false, error: false },
            TyK::Error => Shape { plain: true, error: true },
            TyK::Optional(a) => {
                // `optional` makes something else of these.
                let odd = matches!(self.terms[a.0 as usize], TyK::Optional(_) | TyK::Error | TyK::Never | TyK::Weak(_) | TyK::Step(_) | TyK::NoneT);
                Shape { plain: of(a).plain && !odd, ..of(a) }
            }
            TyK::List(a) | TyK::Set(a) | TyK::Weak(a) | TyK::Step(a) => of(a),
            TyK::Dict(a, b) => all(&[*a, *b]),
            TyK::Tuple(ts) | TyK::Named(_, ts) | TyK::Nom(_, ts) => all(ts),
            TyK::Func(ps, r) => both(all(ps), of(r)),
            _ => Shape { plain: true, error: false },
        };
        self.terms.push(k);
        self.shapes.push(shape);
        Ty(self.terms.len() as u32 - 1)
    }

    fn grow(&mut self) {
        let mut ids = vec![0; self.ids.len() * 2];
        let mask = ids.len() - 1;
        for (i, k) in self.terms.iter().enumerate().filter(|t| !matches!(t.1, TyK::Var(_))) {
            let mut at = hash_of(k) as usize & mask;
            while ids[at] != 0 {
                at = (at + 1) & mask;
            }
            ids[at] = i as u32 + 1;
        }
        self.ids = ids;
    }

    /// `t` has no variables, and there is no simpler form of it.
    #[inline]
    pub fn is_plain(&self, t: Ty) -> bool {
        self.shapes[t.0 as usize].plain
    }

    /// The arguments of all types made of a class so far.
    pub fn args_of(&self, d: DeclId) -> Vec<Rc<[Ty]>> {
        self.terms.iter().filter_map(|t| if let TyK::Nom(e, args) = t { (*e == d).then(|| args.clone()) } else { None }).collect()
    }

    pub fn fresh(&mut self) -> Ty {
        self.fresh_lits(vec![])
    }

    /// Type of an int literal that nothing has fixed yet.
    pub fn fresh_lit(&mut self, origin: Origin) -> Ty {
        self.fresh_lits(vec![origin])
    }

    fn fresh_lits(&mut self, origins: Vec<Origin>) -> Ty {
        self.vars.push(VarData { bound: None, origins, vague: false });
        self.var(self.vars.len() as u32 - 1)
    }

    pub fn list(&mut self, t: Ty) -> Ty {
        self.mk(TyK::List(t))
    }
    pub fn dict(&mut self, k: Ty, v: Ty) -> Ty {
        self.mk(TyK::Dict(k, v))
    }
    pub fn set(&mut self, t: Ty) -> Ty {
        self.mk(TyK::Set(t))
    }
    pub fn tuple(&mut self, ts: Vec<Ty>) -> Ty {
        self.mk(TyK::Tuple(ts.into()))
    }
    pub fn func(&mut self, params: Vec<Ty>, ret: Ty) -> Ty {
        self.mk(TyK::Func(params.into(), ret))
    }
    pub fn int(&mut self, k: IntKind) -> Ty {
        self.mk(TyK::Int(k))
    }
    /// `T?`, flattening nested optionals.
    pub fn optional(&mut self, t: Ty) -> Ty {
        match self.get(t) {
            TyK::Optional(_) | TyK::Error | TyK::Never | TyK::Weak(_) | TyK::Step(_) => self.shallow(t),
            TyK::NoneT => {
                let v = self.fresh();
                self.mk(TyK::Optional(v))
            }
            _ => self.mk(TyK::Optional(t)),
        }
    }

    /// Follows variable bindings at the top of the type. `T?` for a `T` that has turned out to be `int?` is `int?`.
    #[inline]
    pub fn shallow(&self, t: Ty) -> Ty {
        if self.is_plain(t) { t } else { self.follow(t) }
    }

    fn follow(&self, mut t: Ty) -> Ty {
        while let TyK::Var(v) = self.terms[t.0 as usize] {
            match self.vars[v as usize].bound {
                Some(b) => t = b,
                None => break,
            }
        }
        if let TyK::Optional(inner) = self.terms[t.0 as usize] {
            let inner = self.shallow(inner);
            if matches!(self.terms[inner.0 as usize], TyK::Optional(_)) {
                return inner;
            }
        }
        t
    }

    /// Head constructor of a type, with variables resolved.
    pub fn get(&self, t: Ty) -> TyK {
        self.terms[self.shallow(t).0 as usize].clone()
    }

    pub fn kind_ref(&self, t: Ty) -> &TyK {
        &self.terms[self.shallow(t).0 as usize]
    }

    /// The last variable in the binding chain of `t`, bound or not.
    #[inline]
    pub fn root(&self, t: Ty) -> Option<u32> {
        if self.is_plain(t) { None } else { self.root_of(t) }
    }

    fn root_of(&self, mut t: Ty) -> Option<u32> {
        let mut last = None;
        while let TyK::Var(v) = self.terms[t.0 as usize] {
            last = Some(v);
            match self.vars[v as usize].bound {
                Some(b) => t = b,
                None => break,
            }
        }
        last
    }

    /// `t` is a variable created by an int literal, whether or not it was fixed meanwhile.
    pub fn lit_var(&self, t: Ty) -> Option<u32> {
        self.root(t).filter(|&v| !self.vars[v as usize].origins.is_empty())
    }

    /// `t` is still an undecided literal type.
    pub fn open_lit(&self, t: Ty) -> bool {
        self.lit_var(t).is_some_and(|v| self.vars[v as usize].bound.is_none())
    }

    /// `t` is an unbound variable that does not come from a literal.
    pub fn open_var(&self, t: Ty) -> Option<u32> {
        match self.kind_ref(t) {
            TyK::Var(v) if self.vars[*v as usize].origins.is_empty() => Some(*v),
            _ => None,
        }
    }

    pub fn bind(&mut self, v: u32, t: Ty) {
        debug_assert!(self.vars[v as usize].bound.is_none());
        self.vars[v as usize].bound = Some(t);
        self.trail.push(Undo::Bind(v));
    }

    /// Gives a variable another type than it had.
    pub fn rebind(&mut self, v: u32, t: Ty) {
        let old = self.vars[v as usize].bound.replace(t);
        self.trail.push(Undo::Rebind(v, old));
    }

    /// `t` is or contains the variable `v`, bound or not.
    pub fn mentions(&self, t: Ty, v: u32) -> bool {
        !self.is_plain(t) && match &self.terms[t.0 as usize] {
            TyK::Var(w) => *w == v || self.vars[*w as usize].bound.is_some_and(|b| self.mentions(b, v)),
            TyK::List(a) | TyK::Set(a) | TyK::Optional(a) | TyK::Weak(a) => self.mentions(*a, v),
            TyK::Dict(a, b) => self.mentions(*a, v) || self.mentions(*b, v),
            TyK::Tuple(ts) | TyK::Nom(_, ts) | TyK::Named(_, ts) => ts.iter().any(|t| self.mentions(*t, v)),
            TyK::Func(ps, r) => ps.iter().any(|t| self.mentions(*t, v)) || self.mentions(*r, v),
            _ => false,
        }
    }

    pub fn set_origins(&mut self, v: u32, origins: Vec<Origin>) {
        let old = std::mem::replace(&mut self.vars[v as usize].origins, origins);
        self.trail.push(Undo::Origins(v, old));
    }

    pub fn mark(&self) -> usize {
        self.trail.len()
    }

    pub fn rollback(&mut self, mark: usize) {
        while self.trail.len() > mark {
            match self.trail.pop() {
                Some(Undo::Bind(v)) => self.vars[v as usize].bound = None,
                Some(Undo::Rebind(v, old)) => self.vars[v as usize].bound = old,
                Some(Undo::Vague(v)) => self.vars[v as usize].vague = false,
                Some(Undo::Origins(v, old)) => self.vars[v as usize].origins = old,
                Some(Undo::Joined(v, n)) => self.vars[v as usize].origins.truncate(n),
                None => break,
            }
        }
    }

    /// `t`, but only as a guess that anything known for sure replaces.
    pub fn guessed(&mut self, t: Ty) -> Ty {
        let new = self.fresh();
        if let TyK::Var(v) = self.terms[new.0 as usize] {
            self.bind(v, t);
            self.make_vague(v);
        }
        new
    }

    fn make_vague(&mut self, v: u32) {
        if !std::mem::replace(&mut self.vars[v as usize].vague, true) {
            self.trail.push(Undo::Vague(v));
        }
    }

    pub fn occurs(&self, v: u32, t: Ty) -> bool {
        !self.is_plain(t) && match self.kind_ref(t) {
            TyK::Var(w) => *w == v,
            TyK::List(a) | TyK::Set(a) | TyK::Optional(a) | TyK::Weak(a) | TyK::Step(a) => self.occurs(v, *a),
            TyK::Dict(a, b) => self.occurs(v, *a) || self.occurs(v, *b),
            TyK::Tuple(ts) | TyK::Nom(_, ts) | TyK::Named(_, ts) => ts.iter().any(|t| self.occurs(v, *t)),
            TyK::Func(ps, r) => ps.iter().any(|t| self.occurs(v, *t)) || self.occurs(v, *r),
            _ => false,
        }
    }

    /// The literal behind `t` must be a float. True when that can be arranged.
    pub fn promote(&mut self, t: Ty, to: Ty) -> bool {
        let Some(v) = self.lit_var(t) else { return false };
        if self.vars[v as usize].bound.is_none() {
            self.bind(v, to);
        } else {
            let origins = self.vars[v as usize].origins.clone();
            self.restarts.extend(origins);
        }
        true
    }

    /// The int literal behind `t`, if there is one, must be a `Json`.
    pub fn dynamic_literal(&mut self, t: Ty) -> bool {
        let Some(v) = self.lit_var(t) else { return false };
        let origins = self.vars[v as usize].origins.clone();
        self.dynamic.extend(origins);
        true
    }

    /// Two variables that have to be the same type stay the same if one of them gets another type.
    fn link(&mut self, a: Ty, b: Ty) {
        let (Some(x), Some(y)) = (self.root(a), self.root(b)) else { return };
        let plain = |v: u32| self.vars[v as usize].bound.is_some() && self.vars[v as usize].origins.is_empty();
        if x != y && plain(x) && plain(y) {
            let y = self.mk(TyK::Var(y));
            self.rebind(x, y);
        }
    }

    /// Makes two types equal. On failure some variables may have been bound already.
    pub fn unify(&mut self, a: Ty, b: Ty) -> bool {
        let (sa, sb) = (self.shallow(a), self.shallow(b));
        if sa == sb {
            self.link(a, b);
            return true;
        }
        let (ka, kb) = (self.terms[sa.0 as usize].clone(), self.terms[sb.0 as usize].clone());
        match (&ka, &kb) {
            // Spreads the error, so that nothing else complains about an unknown type.
            (TyK::Var(x), TyK::Error) | (TyK::Error, TyK::Var(x)) => {
                if self.loose {
                    self.make_vague(*x);
                } else {
                    self.bind(*x, ERROR);
                }
                true
            }
            (TyK::Error | TyK::Never, _) | (_, TyK::Error | TyK::Never) => true,
            (TyK::Var(x), TyK::Var(y)) => {
                let (x, y) = (*x, *y);
                if self.vars[x as usize].vague || self.vars[y as usize].vague {
                    self.make_vague(x);
                    self.make_vague(y);
                }
                let (ox, oy) = (&self.vars[x as usize].origins, &self.vars[y as usize].origins);
                if ox.is_empty() && (x > y || !oy.is_empty()) {
                    self.bind(x, sb);
                } else if oy.is_empty() {
                    // Of two unknown types the older one stays, so that calls of a generic function
                    // with the same unknown type go on being the same.
                    self.bind(y, sa);
                } else {
                    // The shorter list moves, so that long list literals take linear time.
                    let (from, to, target) = if ox.len() <= oy.len() { (x, y, sb) } else { (y, x, sa) };
                    let more = self.vars[from as usize].origins.clone();
                    let all = &mut self.vars[to as usize].origins;
                    self.trail.push(Undo::Joined(to, all.len()));
                    all.extend(more);
                    self.bind(from, target);
                }
                true
            }
            (TyK::Var(x), _) => self.bind_checked(*x, sb),
            (_, TyK::Var(y)) => self.bind_checked(*y, sa),
            (TyK::List(x), TyK::List(y))
            | (TyK::Set(x), TyK::Set(y))
            | (TyK::Optional(x), TyK::Optional(y))
            | (TyK::Weak(x), TyK::Weak(y))
            | (TyK::Step(x), TyK::Step(y)) => self.unify(*x, *y),
            (TyK::Dict(k1, v1), TyK::Dict(k2, v2)) => self.unify(*k1, *k2) && self.unify(*v1, *v2),
            (TyK::Tuple(x), TyK::Tuple(y)) => self.unify_all(x, y),
            (TyK::Named(m, x), TyK::Named(n, y)) => m == n && self.unify_all(x, y),
            (TyK::Nom(d1, x), TyK::Nom(d2, y)) => d1 == d2 && self.unify_all(x, y),
            (TyK::Func(p1, r1), TyK::Func(p2, r2)) => self.unify_all(p1, p2) && self.unify(*r1, *r2),
            (TyK::Int(IntKind::I64), TyK::Float(_)) if self.lit_var(a).is_some() => self.promote(a, sb),
            (TyK::Float(_), TyK::Int(IntKind::I64)) if self.lit_var(b).is_some() => self.promote(b, sa),
            _ => false,
        }
    }

    fn unify_all(&mut self, a: &[Ty], b: &[Ty]) -> bool {
        a.len() == b.len() && a.iter().zip(b).all(|(x, y)| self.unify(*x, *y))
    }

    fn bind_checked(&mut self, v: u32, t: Ty) -> bool {
        if !self.vars[v as usize].origins.is_empty()
            && !matches!(self.terms[t.0 as usize], TyK::Int(_) | TyK::Float(_))
        {
            return false;
        }
        if self.occurs(v, t) {
            return false;
        }
        let t = if self.loose && self.has_error(t) { self.without_errors(t) } else { t };
        self.bind(v, t);
        true
    }

    /// `(str, ERROR)` where the second type was put off: that part is still open.
    fn without_errors(&mut self, t: Ty) -> Ty {
        let t = self.shallow(t);
        let all = |s: &mut Self, ts: &[Ty]| -> Rc<[Ty]> { ts.iter().map(|t| s.without_errors(*t)).collect() };
        let k = match self.terms[t.0 as usize].clone() {
            TyK::Error => {
                let v = self.fresh();
                if let TyK::Var(v) = self.terms[v.0 as usize] {
                    self.make_vague(v);
                }
                return v;
            }
            TyK::List(a) => TyK::List(self.without_errors(a)),
            TyK::Set(a) => TyK::Set(self.without_errors(a)),
            TyK::Weak(a) => TyK::Weak(self.without_errors(a)),
            TyK::Optional(a) => {
                let a = self.without_errors(a);
                return self.optional(a);
            }
            TyK::Dict(a, b) => TyK::Dict(self.without_errors(a), self.without_errors(b)),
            TyK::Tuple(ts) => TyK::Tuple(all(self, &ts)),
            TyK::Named(ns, ts) => TyK::Named(ns, all(self, &ts)),
            TyK::Nom(d, ts) => TyK::Nom(d, all(self, &ts)),
            TyK::Func(ps, r) => TyK::Func(all(self, &ps), self.without_errors(r)),
            _ => return t,
        };
        self.mk(k)
    }

    /// Replaces bound variables everywhere. Unbound ones stay.
    pub fn zonk(&mut self, t: Ty) -> Ty {
        let t = self.shallow(t);
        if self.is_plain(t) {
            return t;
        }
        match self.terms[t.0 as usize].clone() {
            TyK::List(a) => {
                let a = self.zonk(a);
                self.mk(TyK::List(a))
            }
            TyK::Set(a) => {
                let a = self.zonk(a);
                self.mk(TyK::Set(a))
            }
            TyK::Weak(a) => {
                let a = self.zonk(a);
                self.mk(TyK::Weak(a))
            }
            TyK::Step(a) => {
                let a = self.zonk(a);
                self.mk(TyK::Step(a))
            }
            TyK::Optional(a) => {
                let a = self.zonk(a);
                self.optional(a)
            }
            TyK::Dict(a, b) => {
                let (a, b) = (self.zonk(a), self.zonk(b));
                self.mk(TyK::Dict(a, b))
            }
            TyK::Tuple(ts) => {
                let ts = self.zonk_all(&ts);
                self.mk(TyK::Tuple(ts.into()))
            }
            TyK::Named(ns, ts) => {
                let ts = self.zonk_all(&ts);
                self.mk(TyK::Named(ns, ts.into()))
            }
            TyK::Nom(d, ts) => {
                let ts = self.zonk_all(&ts);
                self.mk(TyK::Nom(d, ts.into()))
            }
            TyK::Func(ps, r) => {
                let ps = self.zonk_all(&ps);
                let r = self.zonk(r);
                self.mk(TyK::Func(ps.into(), r))
            }
            _ => t,
        }
    }

    /// `t` as it is known now, in a form that outlives an undo: see [`Known`].
    pub fn capture(&mut self, t: Ty) -> Known {
        let mut k = Known { ty: t, lits: vec![], open: false, vague: false };
        k.ty = self.capture_in(t, &mut k);
        k
    }

    fn capture_in(&mut self, mut t: Ty, k: &mut Known) -> Ty {
        if self.is_plain(t) {
            return t;
        }
        let mut lit = None;
        while let TyK::Var(v) = self.terms[t.0 as usize] {
            let d = &self.vars[v as usize];
            k.vague |= d.vague;
            if !d.origins.is_empty() {
                lit = Some(v);
            }
            match d.bound {
                Some(b) => t = b,
                None => {
                    k.open |= lit.is_none();
                    break;
                }
            }
        }
        if let (Some(v), TyK::Var(_) | TyK::Int(IntKind::I64)) = (lit, &self.terms[t.0 as usize]) {
            if !k.lits.iter().any(|l| l.0 == v) {
                k.lits.push((v, self.vars[v as usize].origins.clone()));
            }
            return self.mk(TyK::Var(v));
        }
        self.map_parts(t, &mut |s, t| s.capture_in(t, k))
    }

    /// The captured type with new variables for the literals and for what was open.
    pub fn renew(&mut self, k: &Known, lit: &mut dyn FnMut(&mut Self, &[Origin]) -> Ty) -> Ty {
        let mut made: HashMap<u32, Ty> = HashMap::default();
        self.renew_in(k.ty, k, lit, &mut made)
    }

    fn renew_in(&mut self, t: Ty, k: &Known, lit: &mut dyn FnMut(&mut Self, &[Origin]) -> Ty, made: &mut HashMap<u32, Ty>) -> Ty {
        if let TyK::Var(v) = self.terms[t.0 as usize] {
            if let Some(&t) = made.get(&v) {
                return t;
            }
            let new = match k.lits.iter().find(|l| l.0 == v) {
                Some((_, origins)) => lit(self, origins),
                None => self.fresh(),
            };
            made.insert(v, new);
            return new;
        }
        let new = self.map_parts(t, &mut |s, t| s.renew_in(t, k, lit, made));
        // With variables of its own it can still get another type.
        let v = self.fresh();
        self.unify(v, new);
        v
    }

    pub fn literal_type(&mut self, origins: Vec<Origin>) -> Ty {
        if origins.is_empty() { INT } else { self.fresh_lits(origins) }
    }

    /// The same head with every part of the type replaced.
    fn map_parts(&mut self, t: Ty, f: &mut dyn FnMut(&mut Self, Ty) -> Ty) -> Ty {
        let k = match self.terms[t.0 as usize].clone() {
            TyK::List(a) => TyK::List(f(self, a)),
            TyK::Set(a) => TyK::Set(f(self, a)),
            TyK::Weak(a) => TyK::Weak(f(self, a)),
            TyK::Optional(a) => {
                let a = f(self, a);
                return self.optional(a);
            }
            TyK::Dict(a, b) => TyK::Dict(f(self, a), f(self, b)),
            TyK::Tuple(ts) => TyK::Tuple(ts.iter().map(|t| f(self, *t)).collect()),
            TyK::Named(ns, ts) => TyK::Named(ns, ts.iter().map(|t| f(self, *t)).collect()),
            TyK::Nom(d, ts) => TyK::Nom(d, ts.iter().map(|t| f(self, *t)).collect()),
            TyK::Func(ps, r) => TyK::Func(ps.iter().map(|t| f(self, *t)).collect(), f(self, r)),
            _ => return t,
        };
        self.mk(k)
    }

    pub fn zonk_all(&mut self, ts: &[Ty]) -> Vec<Ty> {
        ts.iter().map(|t| self.zonk(*t)).collect()
    }

    pub fn has_vars(&self, t: Ty) -> bool {
        !self.is_plain(t) && match self.kind_ref(t) {
            TyK::Var(_) => true,
            TyK::List(a) | TyK::Set(a) | TyK::Optional(a) | TyK::Weak(a) | TyK::Step(a) => self.has_vars(*a),
            TyK::Dict(a, b) => self.has_vars(*a) || self.has_vars(*b),
            TyK::Tuple(ts) | TyK::Nom(_, ts) | TyK::Named(_, ts) => ts.iter().any(|t| self.has_vars(*t)),
            TyK::Func(ps, r) => ps.iter().any(|t| self.has_vars(*t)) || self.has_vars(*r),
            _ => false,
        }
    }

    pub fn has_error(&self, t: Ty) -> bool {
        let t = self.shallow(t);
        if self.is_plain(t) {
            return self.shapes[t.0 as usize].error;
        }
        match &self.terms[t.0 as usize] {
            TyK::Error => true,
            TyK::List(a) | TyK::Set(a) | TyK::Optional(a) | TyK::Weak(a) | TyK::Step(a) => self.has_error(*a),
            TyK::Dict(a, b) => self.has_error(*a) || self.has_error(*b),
            TyK::Tuple(ts) | TyK::Nom(_, ts) | TyK::Named(_, ts) => ts.iter().any(|t| self.has_error(*t)),
            TyK::Func(ps, r) => ps.iter().any(|t| self.has_error(*t)) || self.has_error(*r),
            _ => false,
        }
    }

    /// The classes, structs and enums in a type.
    pub fn decls(&self, t: Ty, out: &mut Vec<u32>) {
        match self.kind_ref(t) {
            TyK::List(a) | TyK::Set(a) | TyK::Optional(a) | TyK::Weak(a) | TyK::Step(a) => self.decls(*a, out),
            TyK::Dict(a, b) => [a, b].into_iter().for_each(|t| self.decls(*t, out)),
            TyK::Tuple(ts) => ts.iter().for_each(|t| self.decls(*t, out)),
            TyK::Func(ps, r) => ps.iter().chain([r]).for_each(|t| self.decls(*t, out)),
            TyK::Nom(d, ts) => {
                out.push(d.0);
                ts.iter().for_each(|t| self.decls(*t, out));
            }
            _ => {}
        }
    }

    /// Unbound variables inside `t`, in order of appearance.
    pub fn free_vars(&self, t: Ty, out: &mut Vec<u32>) {
        if self.is_plain(t) {
            return;
        }
        match self.kind_ref(t) {
            TyK::Var(v) => {
                if !out.contains(v) {
                    out.push(*v)
                }
            }
            TyK::List(a) | TyK::Set(a) | TyK::Optional(a) | TyK::Weak(a) | TyK::Step(a) => self.free_vars(*a, out),
            TyK::Dict(a, b) => {
                self.free_vars(*a, out);
                self.free_vars(*b, out);
            }
            TyK::Tuple(ts) | TyK::Nom(_, ts) | TyK::Named(_, ts) => ts.iter().for_each(|t| self.free_vars(*t, out)),
            TyK::Func(ps, r) => {
                ps.iter().for_each(|t| self.free_vars(*t, out));
                self.free_vars(*r, out);
            }
            _ => {}
        }
    }

    /// Number of parts of a captured type that are known.
    pub fn weight(&self, k: &Known) -> u32 {
        self.weight_in(k.ty, k)
    }

    fn weight_in(&self, t: Ty, k: &Known) -> u32 {
        let all = |ts: &[Ty]| ts.iter().map(|t| self.weight_in(*t, k)).sum::<u32>();
        match &self.terms[t.0 as usize] {
            TyK::Var(v) => u32::from(k.lits.iter().any(|l| l.0 == *v)),
            TyK::List(a) | TyK::Set(a) | TyK::Optional(a) | TyK::Weak(a) => 1 + self.weight_in(*a, k),
            TyK::Dict(a, b) => 1 + all(&[*a, *b]),
            TyK::Tuple(ts) | TyK::Nom(_, ts) | TyK::Named(_, ts) => 1 + all(ts),
            TyK::Func(ps, r) => 1 + all(ps) + self.weight_in(*r, k),
            _ => 1,
        }
    }

    /// Whether a type is so large that only runaway instantiation such as `def f(x): f([x])` or
    /// `def f(x): f((x, x))` can have made it. Never looks at more than a few thousand parts.
    pub fn oversized(&self, t: Ty) -> bool {
        fn visit(s: &Types, t: Ty, depth: u32, left: &mut u32) -> bool {
            if depth == 0 || *left == 0 {
                return true;
            }
            // Only types with parts count: a long tuple of numbers is just a long line in the program.
            if !matches!(s.kind_ref(t), TyK::Var(_) | TyK::Bool | TyK::Int(_) | TyK::Float(_) | TyK::Str) {
                *left -= 1;
            }
            let mut any = |ts: &[Ty]| ts.iter().any(|t| visit(s, *t, depth - 1, left));
            match s.kind_ref(t) {
                TyK::List(a) | TyK::Set(a) | TyK::Optional(a) | TyK::Weak(a) | TyK::Step(a) => any(&[*a]),
                TyK::Dict(a, b) => any(&[*a, *b]),
                TyK::Tuple(ts) | TyK::Nom(_, ts) | TyK::Named(_, ts) => any(ts),
                TyK::Func(ps, r) => any(ps) || any(&[*r]),
                _ => false,
            }
        }
        visit(self, t, 25, &mut 2000)
    }

    /// Source form of a type, for messages and display names.
    pub fn show(&self, t: Ty) -> String {
        let mut out = String::new();
        self.write(t, &mut out);
        out
    }

    pub fn show_all(&self, ts: &[Ty]) -> String {
        let mut out = String::new();
        self.write_all(ts, &mut out);
        out
    }

    fn write_all(&self, ts: &[Ty], out: &mut String) {
        for (i, t) in ts.iter().enumerate() {
            if i > 0 {
                out.push_str(", ");
            }
            self.write(*t, out);
        }
    }

    fn write(&self, t: Ty, out: &mut String) {
        /// The parts one after the other: texts, types and lists of types.
        macro_rules! put {
            (@ [$ts:expr]) => { self.write_all($ts, out) };
            (@ ($t:expr)) => { self.write($t, out) };
            (@ $text:expr) => { out.push_str($text) };
            ($($part:tt)*) => {{ $(put!(@ $part);)* }};
        }
        match self.kind_ref(t) {
            TyK::Error => put!("?"),
            TyK::Never => put!("never"),
            TyK::NoneT => put!("none"),
            TyK::Var(v) if self.vars[*v as usize].origins.is_empty() => put!("?"),
            TyK::Var(_) => put!("int"),
            TyK::Unit => put!("none"),
            TyK::Bool => put!("bool"),
            TyK::Int(k) => out.push_str(k.name()),
            TyK::Float(FloatKind::F64) => put!("float"),
            TyK::Float(FloatKind::F32) => put!("f32"),
            TyK::Str => put!("str"),
            TyK::List(a) => put!("list[" (*a) "]"),
            TyK::Set(a) => put!("set[" (*a) "]"),
            TyK::Dict(k, v) => put!("dict[" (*k) ", " (*v) "]"),
            TyK::Tuple(ts) if ts.len() == 1 => put!("(" (ts[0]) ",)"),
            TyK::Tuple(ts) => put!("(" [ts] ")"),
            TyK::Named(ns, ts) => {
                put!("**(");
                for (i, (n, t)) in ns.iter().zip(ts.iter()).enumerate() {
                    out.push_str(if i > 0 { ", " } else { "" });
                    put!(n ": " (*t));
                }
                put!(")");
            }
            TyK::Optional(a) => match self.kind_ref(*a) {
                TyK::Nom(d, _) if &*self.decl_names[d.0 as usize] == "__Nothing" => put!("none"),
                TyK::Func(..) => put!("(" (*a) ")?"),
                // Only `none` is known so far; `??` would say nothing.
                TyK::Var(v) if self.vars[*v as usize].origins.is_empty() => put!("none"),
                _ => put!((*a) "?"),
            },
            TyK::Func(ps, r) => match self.kind_ref(*r) {
                TyK::Unit => put!("fn(" [ps] ")"),
                _ => put!("fn(" [ps] ") -> " (*r)),
            },
            TyK::Nom(d, ts) => match &*self.decl_names[d.0 as usize] {
                "__Lost" => put!("?"),
                name if ts.is_empty() => put!(name),
                "__Tuple" => put!("tuple[" [ts] ", ...]"),
                "__Outcome" => put!([ts] " | Exception"),
                name => put!(name "[" [ts] "]"),
            },
            TyK::Weak(a) => put!("weak " (*a)),
            TyK::Step(a) => put!("step of " (*a)),
            TyK::Ptr => put!("ptr"),
            TyK::JsVal => put!("jsval"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn origin() -> Origin {
        Origin { span: Span::default(), owner: Owner::Inst(0) }
    }

    #[test]
    fn unify_and_rollback() {
        let mut t = Types::new();
        let a = t.fresh();
        let l = t.list(a);
        let li = t.list(INT);
        let m = t.mark();
        assert!(t.unify(l, li));
        assert_eq!(t.zonk(l), li);
        t.rollback(m);
        assert!(t.has_vars(l));
        assert!(!t.unify(a, l), "infinite type");
    }

    #[test]
    fn literals_become_floats() {
        let mut t = Types::new();
        let n = t.fresh_lit(origin());
        assert!(t.unify(n, FLOAT));
        assert_eq!(t.shallow(n), FLOAT);
        let n = t.fresh_lit(origin());
        assert!(t.unify(n, INT));
        assert!(t.restarts.is_empty());
        assert!(t.unify(n, FLOAT));
        assert_eq!(t.restarts.len(), 1);
        let n = t.fresh_lit(origin());
        assert!(!t.unify(n, STR));
    }
}
