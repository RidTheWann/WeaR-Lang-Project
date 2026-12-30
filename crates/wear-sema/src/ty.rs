//! Types during inference: interned terms with unification variables, and an undo log so that a
//! function body can be checked again when an int literal turns out to be a float.

use std::collections::HashMap;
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
}

enum Undo {
    Bind(u32),
    Origins(u32, Vec<Origin>),
    /// Origins were added at the end; the old number of them.
    Joined(u32, usize),
}

pub struct Types {
    terms: Vec<TyK>,
    ids: HashMap<TyK, Ty>,
    pub vars: Vec<VarData>,
    trail: Vec<Undo>,
    /// Literal types that were fixed as int too early.
    pub restarts: Vec<Origin>,
    pub decl_names: Vec<Rc<str>>,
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
    pub fn new() -> Self {
        let mut t = Types {
            terms: vec![],
            ids: HashMap::new(),
            vars: vec![],
            trail: vec![],
            restarts: vec![],
            decl_names: vec![],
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
        if let Some(&t) = self.ids.get(&k) {
            return t;
        }
        let t = Ty(self.terms.len() as u32);
        self.terms.push(k.clone());
        self.ids.insert(k, t);
        t
    }

    pub fn fresh(&mut self) -> Ty {
        self.vars.push(VarData { bound: None, origins: vec![] });
        let v = self.vars.len() as u32 - 1;
        self.mk(TyK::Var(v))
    }

    /// Type of an int literal that nothing has fixed yet.
    pub fn fresh_lit(&mut self, origin: Origin) -> Ty {
        self.vars.push(VarData { bound: None, origins: vec![origin] });
        let v = self.vars.len() as u32 - 1;
        self.mk(TyK::Var(v))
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

    /// Follows variable bindings at the top of the type.
    pub fn shallow(&self, mut t: Ty) -> Ty {
        while let TyK::Var(v) = self.terms[t.0 as usize] {
            match self.vars[v as usize].bound {
                Some(b) => t = b,
                None => break,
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
    fn last_var(&self, mut t: Ty) -> Option<u32> {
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
        self.last_var(t).filter(|&v| !self.vars[v as usize].origins.is_empty())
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
                Some(Undo::Origins(v, old)) => self.vars[v as usize].origins = old,
                Some(Undo::Joined(v, n)) => self.vars[v as usize].origins.truncate(n),
                None => break,
            }
        }
    }

    fn occurs(&self, v: u32, t: Ty) -> bool {
        match self.kind_ref(t) {
            TyK::Var(w) => *w == v,
            TyK::List(a) | TyK::Set(a) | TyK::Optional(a) | TyK::Weak(a) | TyK::Step(a) => self.occurs(v, *a),
            TyK::Dict(a, b) => self.occurs(v, *a) || self.occurs(v, *b),
            TyK::Tuple(ts) | TyK::Nom(_, ts) => ts.iter().any(|t| self.occurs(v, *t)),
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

    /// Makes two types equal. On failure some variables may have been bound already.
    pub fn unify(&mut self, a: Ty, b: Ty) -> bool {
        let (sa, sb) = (self.shallow(a), self.shallow(b));
        if sa == sb {
            return true;
        }
        let (ka, kb) = (self.terms[sa.0 as usize].clone(), self.terms[sb.0 as usize].clone());
        match (&ka, &kb) {
            // Spreads the error, so that nothing else complains about an unknown type.
            (TyK::Var(x), TyK::Error) | (TyK::Error, TyK::Var(x)) => {
                self.bind(*x, ERROR);
                true
            }
            (TyK::Error | TyK::Never, _) | (_, TyK::Error | TyK::Never) => true,
            (TyK::Var(x), TyK::Var(y)) => {
                let (x, y) = (*x, *y);
                let (ox, oy) = (&self.vars[x as usize].origins, &self.vars[y as usize].origins);
                if ox.is_empty() {
                    self.bind(x, sb);
                } else if oy.is_empty() {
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
        self.bind(v, t);
        true
    }

    /// Replaces bound variables everywhere. Unbound ones stay.
    pub fn zonk(&mut self, t: Ty) -> Ty {
        let t = self.shallow(t);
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

    pub fn zonk_all(&mut self, ts: &[Ty]) -> Vec<Ty> {
        ts.iter().map(|t| self.zonk(*t)).collect()
    }

    pub fn has_vars(&self, t: Ty) -> bool {
        match self.kind_ref(t) {
            TyK::Var(_) => true,
            TyK::List(a) | TyK::Set(a) | TyK::Optional(a) | TyK::Weak(a) | TyK::Step(a) => self.has_vars(*a),
            TyK::Dict(a, b) => self.has_vars(*a) || self.has_vars(*b),
            TyK::Tuple(ts) | TyK::Nom(_, ts) => ts.iter().any(|t| self.has_vars(*t)),
            TyK::Func(ps, r) => ps.iter().any(|t| self.has_vars(*t)) || self.has_vars(*r),
            _ => false,
        }
    }

    pub fn has_error(&self, t: Ty) -> bool {
        match self.kind_ref(t) {
            TyK::Error => true,
            TyK::List(a) | TyK::Set(a) | TyK::Optional(a) | TyK::Weak(a) | TyK::Step(a) => self.has_error(*a),
            TyK::Dict(a, b) => self.has_error(*a) || self.has_error(*b),
            TyK::Tuple(ts) | TyK::Nom(_, ts) => ts.iter().any(|t| self.has_error(*t)),
            TyK::Func(ps, r) => ps.iter().any(|t| self.has_error(*t)) || self.has_error(*r),
            _ => false,
        }
    }

    /// Unbound variables inside `t`, in order of appearance.
    pub fn free_vars(&self, t: Ty, out: &mut Vec<u32>) {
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
            TyK::Tuple(ts) | TyK::Nom(_, ts) => ts.iter().for_each(|t| self.free_vars(*t, out)),
            TyK::Func(ps, r) => {
                ps.iter().for_each(|t| self.free_vars(*t, out));
                self.free_vars(*r, out);
            }
            _ => {}
        }
    }

    /// Nesting depth, to stop runaway instantiation such as `def f(x): f([x])`.
    pub fn depth(&self, t: Ty) -> u32 {
        1 + match self.kind_ref(t) {
            TyK::List(a) | TyK::Set(a) | TyK::Optional(a) | TyK::Weak(a) | TyK::Step(a) => self.depth(*a),
            TyK::Dict(a, b) => self.depth(*a).max(self.depth(*b)),
            TyK::Tuple(ts) | TyK::Nom(_, ts) => ts.iter().map(|t| self.depth(*t)).max().unwrap_or(0),
            TyK::Func(ps, r) => ps.iter().map(|t| self.depth(*t)).max().unwrap_or(0).max(self.depth(*r)),
            _ => 0,
        }
    }

    /// Source form of a type, for messages and display names.
    pub fn show(&self, t: Ty) -> String {
        match self.kind_ref(t) {
            TyK::Error => "?".into(),
            TyK::Never => "never".into(),
            TyK::NoneT => "none".into(),
            TyK::Var(v) => {
                if self.vars[*v as usize].origins.is_empty() { "?".into() } else { "int".into() }
            }
            TyK::Unit => "none".into(),
            TyK::Bool => "bool".into(),
            TyK::Int(k) => k.name().into(),
            TyK::Float(FloatKind::F64) => "float".into(),
            TyK::Float(FloatKind::F32) => "f32".into(),
            TyK::Str => "str".into(),
            TyK::List(a) => format!("list[{}]", self.show(*a)),
            TyK::Set(a) => format!("set[{}]", self.show(*a)),
            TyK::Dict(k, v) => format!("dict[{}, {}]", self.show(*k), self.show(*v)),
            TyK::Tuple(ts) if ts.len() == 1 => format!("({},)", self.show(ts[0])),
            TyK::Tuple(ts) => format!("({})", self.show_all(ts)),
            TyK::Optional(a) => match self.kind_ref(*a) {
                TyK::Func(..) => format!("({})?", self.show(*a)),
                // Only `none` is known so far; `??` would say nothing.
                TyK::Var(v) if self.vars[*v as usize].origins.is_empty() => "none".into(),
                _ => format!("{}?", self.show(*a)),
            },
            TyK::Func(ps, r) => match self.kind_ref(*r) {
                TyK::Unit => format!("fn({})", self.show_all(ps)),
                _ => format!("fn({}) -> {}", self.show_all(ps), self.show(*r)),
            },
            TyK::Nom(d, ts) if ts.is_empty() => self.decl_names[d.0 as usize].to_string(),
            TyK::Nom(d, ts) => format!("{}[{}]", self.decl_names[d.0 as usize], self.show_all(ts)),
            TyK::Weak(a) => format!("weak {}", self.show(*a)),
            TyK::Step(a) => format!("step of {}", self.show(*a)),
            TyK::Ptr => "ptr".into(),
            TyK::JsVal => "jsval".into(),
        }
    }

    pub fn show_all(&self, ts: &[Ty]) -> String {
        ts.iter().map(|t| self.show(*t)).collect::<Vec<_>>().join(", ")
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
