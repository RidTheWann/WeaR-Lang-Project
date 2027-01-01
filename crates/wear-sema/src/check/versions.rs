//! Local functions that use variables of the enclosing function and get values of several types:
//!
//! ```text
//! def run():
//!     log = []
//!     def note(x):
//!         log.append(x)
//!         return x
//!     note(1)
//!     note("a")
//! ```
//!
//! A function at the top level is compiled once per combination of argument types. `note` is a closure in a variable, whose
//! type the first call decides; for arguments that do not fit there is one more closure of the same function, in a variable
//! of its own next to the first one.

use super::calls::{any_values, default_name, Av, CallArg};
use super::exprs::Res;
use super::infer::Why;
use super::*;
use std::hash::{DefaultHasher, Hash, Hasher};
use wear_syntax::ast::{Expr, ExprKind};
use wear_ir::IntKind;
use wear_syntax::source::FileId;

/// More versions of one function than any sane program needs: the types grow with every call then.
const MOST: usize = 8;

/// Literals inside literals that are tried without the type of the parameter.
const MOST_TRIES: u32 = 3;

/// One more closure of the local function in the variable `of`.
#[derive(Clone, Copy)]
pub struct Version {
    of: VarId,
    pub(super) var: VarId,
    /// `None` until the `def` has been reached.
    lam: Option<LamId>,
    /// Made from the types of the parameters.
    id: u64,
}

impl Version {
    /// The closures from `lambdas` on are forgotten.
    pub(super) fn undo(&mut self, lambdas: usize) {
        self.lam = self.lam.filter(|l| l.ix() < lambdas);
    }
}

/// An argument of a call, or a default value.
struct Given<'a> {
    param: usize,
    value: Option<Av<'a>>,
    /// `None`: a lambda, which waits for the types of the function that is called.
    x: Option<TExpr>,
}

/// The program says what type the parameter has.
fn typed(p: &ast::Param) -> bool {
    p.ty.is_some() && !any_values(p)
}

impl<'a> Checker<'a> {
    /// `span` as the place of a literal in the closure that is checked now: another version of the function may need
    /// another type for the same literal.
    pub(super) fn own_place(&self, span: Span) -> Span {
        match self.trace_within(0, &self.cxr().env) {
            0 => span,
            t => Span { file: FileId(span.file.0 | (1 + t as u32 % 0xffe) << 20), ..span },
        }
    }

    /// `base`, or another number in a version of a local function.
    pub(super) fn trace_within(&self, base: u64, env: &Env) -> u64 {
        let versions = env.frames.iter().filter_map(|f| f.lambda).map(|l| self.lambdas[l.ix()].version);
        versions.filter(|v| *v != 0).fold(base, |t, v| t.rotate_left(7) ^ v)
    }

    /// The type of what the local function `f` returns.
    pub(super) fn local_ret(&mut self, f: &'a ast::FuncDef, trace: u64) -> Ty {
        let env = &self.cxr().env;
        let (module, generics) = (env.module, env.generics.clone());
        let at = f.name.span;
        let ret = match &f.ret {
            _ if scan::yields(&f.body) => return self.generator_ret(f, module, &generics, (trace, at, u32::MAX)),
            Some(te) => self.lower_ret_in(te, module, &generics),
            None if scan::returns_value(&f.body) => self.open_at((trace, at, 0)),
            None => UNIT,
        };
        if f.is_async { self.coro_type(ret) } else { ret }
    }

    /// The `def` of the function in `v` has been reached and made the closure `x`.
    pub(super) fn first_version(&mut self, v: VarId, x: &TExpr) {
        let TK::Lambda(l) = x.kind else { return };
        self.cx().made.insert(v, l);
        for i in 0..self.cxr().versions.len() {
            let w = self.cxr().versions[i];
            if w.of == v && w.lam.is_none() {
                self.make_version(i);
            }
        }
    }

    /// Arguments of a call of the local function `def` in the variable `v`, in the order of their evaluation, and the version
    /// of the function that takes them.
    pub(super) fn version_args(&mut self, v: VarId, def: &'a ast::FuncDef, args: &[CallArg<'a>], slots: &[Option<usize>], span: Span) -> (VarId, Vec<(usize, TExpr)>) {
        let first = self.version_params(v);
        let mut given = vec![];
        for (i, a) in args.iter().enumerate() {
            let Some(param) = slots.iter().position(|s| *s == Some(i)) else { continue };
            let waits = matches!(&a.value, Av::E(Expr { kind: ExprKind::Lambda { params, .. }, .. }) if !params.is_empty());
            let x = (!waits).then(|| self.version_arg(&a.value, first[param], typed(&def.params[param])));
            given.push(Given { param, value: Some(a.value.clone()), x });
        }
        for (param, p) in def.params.iter().enumerate() {
            let (None, Some(default)) = (slots[param], &p.default) else { continue };
            let x = match self.resolve(&default_name(def, p)) {
                Res::Var(v) => self.read_var(v, span, false),
                _ => self.version_arg(&Av::E(default), first[param], typed(p)),
            };
            given.push(Given { param, value: None, x: Some(x) });
        }
        let types: Vec<(usize, Ty)> = given.iter().filter_map(|g| Some((g.param, g.x.as_ref()?.ty))).collect();
        let v = self.pick_version(v, def, &types);
        let params = self.version_params(v);
        let mut out = vec![];
        for g in given {
            let p = &def.params[g.param];
            let ty = params[g.param];
            let why = Why::Arg { func: def.name.name.to_string(), param: p.name.name.clone() };
            let x = match (g.x, &g.value) {
                (Some(x), _) => x,
                (None, Some(value)) => self.av(value, Some(ty)),
                _ => continue,
            };
            let x = self.require_value(x);
            let x = match (&p.default, &g.value) {
                (Some(d), Some(value)) => self.or_default(value, x, &mut Some(ty), &why, |s, w| match s.resolve(&default_name(def, p)) {
                    Res::Var(v) => s.read_var(v, span, false),
                    _ => s.expr(d, w),
                }),
                _ => x,
            };
            if g.value.is_some() {
                self.keeps_default(x.ty, ty, p.ty.as_ref());
            }
            out.push((g.param, self.coerce(x, ty, &why)));
        }
        (v, out)
    }

    fn version_params(&self, v: VarId) -> Vec<Ty> {
        match self.t.get(self.var_ty(v)) {
            TyK::Func(ps, _) => ps.to_vec(),
            _ => vec![],
        }
    }

    /// An argument for a parameter that has the type `want` in the first version: with its own type if it does not fit there.
    fn version_arg(&mut self, value: &Av<'a>, want: Ty, typed: bool) -> TExpr {
        let fixed = typed || self.cxr().env.is_std || self.t.open_var(want).is_some();
        let func = matches!(self.t.get(want), TyK::Func(..));
        // What such an expression gives does not depend on the type that is wanted.
        let plain = match value {
            Av::E(e) => !func && !matches!(
                e.kind,
                ExprKind::List(_)
                    | ExprKind::Dict(_)
                    | ExprKind::Set(_)
                    | ExprKind::Tuple(_)
                    | ExprKind::ListComp { .. }
                    | ExprKind::DictComp { .. }
                    | ExprKind::SetComp { .. }
                    | ExprKind::GenExp { .. }
                    | ExprKind::Cond { .. }
                    | ExprKind::And(..)
                    | ExprKind::Or(..)
                    | ExprKind::Coalesce(..)
                    | ExprKind::None
            ),
            Av::T(x) | Av::Maybe(_, x) => return x.clone(),
            Av::Rest(..) => false,
            Av::Pack(..) => false,
        };
        if fixed || !plain && self.tries >= MOST_TRIES || matches!(value, Av::Rest(..)) {
            return self.av(value, Some(want));
        }
        if plain {
            return self.av(value, None);
        }
        let before = self.moment();
        self.tries += 1;
        let x = self.av(value, None);
        self.tries -= 1;
        if !self.failed_since(&before) && self.apart(x.ty, want) {
            return x;
        }
        self.go_back(&before);
        self.av(value, Some(want))
    }

    /// The version of the function in `v` that takes arguments of these types.
    fn pick_version(&mut self, v: VarId, def: &'a ast::FuncDef, types: &[(usize, Ty)]) -> VarId {
        if self.cxr().env.is_std {
            return v;
        }
        let more: Vec<VarId> = self.cxr().versions.iter().filter(|w| w.of == v).map(|w| w.var).collect();
        for w in std::iter::once(v).chain(more.iter().copied()) {
            let params = self.version_params(w);
            if types.iter().all(|(p, t)| typed(&def.params[*p]) || !self.apart(*t, params[*p])) {
                return w;
            }
        }
        if more.len() >= MOST { v } else { self.new_version(v, def, types) }
    }

    fn new_version(&mut self, v: VarId, def: &'a ast::FuncDef, types: &[(usize, Ty)]) -> VarId {
        let first = self.version_params(v);
        let mut params = vec![];
        for (i, p) in def.params.iter().enumerate() {
            let given = types.iter().find(|t| t.0 == i).map(|t| t.1).filter(|t| !typed(p) && self.t.get(*t) != TyK::NoneT);
            params.push(match given {
                Some(t) if self.t.open_var(first[i]).is_some() || self.apart(t, first[i]) => Some(self.settle(t)),
                _ if self.t.open_var(first[i]).is_some() => None,
                _ => Some(self.settle(first[i])),
            });
        }
        let mut h = DefaultHasher::new();
        params.iter().for_each(|t| t.map(|t| self.show(t)).hash(&mut h));
        let id = h.finish() | 1;
        let trace = self.trace() ^ id;
        let params = params.into_iter().zip(&def.params).map(|(t, p)| t.unwrap_or_else(|| self.open_at((trace, p.name.span, 0)))).collect();
        let ret = self.local_ret(def, trace);
        let ty = self.t.func(params, ret);
        let old = self.cxr().vars[v.ix()].clone();
        let var = VarId(self.cxr().vars.len() as u32);
        self.cx().vars.push(VarInfo { ty, ..old });
        self.cx().versions.push(Version { of: v, var, lam: None, id });
        let i = self.cxr().versions.len() - 1;
        self.make_version(i);
        var
    }

    /// The closure, as the `def` makes it.
    fn make_version(&mut self, i: usize) {
        let Version { of, var, id, .. } = self.cxr().versions[i];
        let Some(first) = self.cxr().made.get(&of).copied().filter(|l| l.ix() < self.lambdas.len()) else { return };
        let Lam { src: src @ LamSrc::Def(_), span, env: Some(env), .. } = &self.lambdas[first.ix()] else { return };
        let (src, span, (env, flow)) = (src.clone(), *span, (**env).clone());
        let TyK::Func(params, ret) = self.t.get(self.var_ty(var)) else { return };
        let c = self.cx();
        let old = (std::mem::replace(&mut c.env, env), std::mem::replace(&mut c.flow, flow), c.init.take());
        let x = self.closure(src, params.to_vec(), ret, span);
        let c = self.cx();
        (c.env, c.flow, c.init) = old;
        let TK::Lambda(l) = x.kind else { return };
        self.lambdas[l.ix()].version = id;
        self.cx().versions[i].lam = Some(l);
        self.check_ready(l);
    }

    /// Every version gets its closure where the first one does.
    pub(super) fn place_versions(&mut self, body: &mut TBlock) {
        let found: Vec<(VarId, VarId, LamId)> = self.cxr().versions.iter().filter_map(|w| Some((w.of, w.var, w.lam?))).collect();
        if found.is_empty() {
            return;
        }
        let types: Vec<Ty> = found.iter().map(|w| self.var_ty(w.1)).collect();
        let mut place = |b: &mut TBlock| {
            for i in (0..b.len()).rev() {
                let TS::Let(v, Some(_)) = b[i].kind else { continue };
                let span = b[i].span;
                let more = found.iter().zip(&types).filter(|(w, _)| w.0 == v);
                let more: Vec<TStmt> = more.map(|(w, t)| TStmt { kind: TS::Let(w.1, Some(TExpr::new(TK::Lambda(w.2), *t, span))), span }).collect();
                b.splice(i + 1..i + 1, more);
            }
        };
        each_block(body, &mut place);
        for i in self.cxr().first_lam..self.lambdas.len() {
            if self.lambdas[i].ctx == self.cur {
                if let LamState::Done(b) = &mut self.lambdas[i].state {
                    each_block(b, &mut place);
                }
            }
        }
    }

    /// The types of the parameters of the local function `def` in `v`, for a closure that calls it: not those which its
    /// first version has got from a call, when the function is used with others too.
    pub(super) fn version_declared(&mut self, v: VarId, def: &ast::FuncDef) -> Vec<Option<Ty>> {
        let params = self.version_params(v);
        let one = self.cxr().env.is_std || !self.wrap_locals;
        params.into_iter().zip(&def.params).map(|(t, p)| Some(t).filter(|_| one || typed(p))).collect()
    }

    /// The function value `f` in `f(x)` takes a `want`, and `x` is a `given`. It may be a local function that some other
    /// call has given its types: as the value of a closure that calls it, it has versions.
    pub(super) fn note_misfit(&mut self, given: Ty, want: Ty) {
        if self.has_open_locals && !self.wrap_locals && !self.wants_wraps {
            self.wants_wraps = self.apart(given, want);
        }
    }

    /// `xs.sort(key=f)` where the first version of the local function `f` takes other values.
    pub(super) fn version_value(&mut self, e: &'a Expr, v: VarId, want: Option<Ty>) -> Option<TExpr> {
        let def = self.cxr().vars[v.ix()].def.filter(|d| !d.params.iter().any(|p| p.star || p.rest || p.named))?;
        if self.wrap_locals && !self.cxr().env.is_std && !def.params.iter().all(typed) {
            let declared = self.version_declared(v, def);
            return Some(self.lambda_of(LamSrc::Name(e), want, declared, e.span));
        }
        let want = want.filter(|_| !self.cxr().env.is_std)?;
        let given = self.expected(want, |k| if let TyK::Func(ps, _) = k { Some(ps.to_vec()) } else { None })?;
        let first = self.version_params(v);
        if given.len() != first.len() || !(0..first.len()).any(|i| !typed(&def.params[i]) && self.t.open_var(first[i]).is_none()) {
            return None;
        }
        if (0..first.len()).any(|i| self.t.open_var(given[i]).is_some()) {
            // `map(f, names)`: the function is checked before the names, and the call inside finds the version.
            return Some(self.lambda_of(LamSrc::Name(e), Some(want), vec![], e.span));
        }
        let types: Vec<(usize, Ty)> = given.into_iter().enumerate().collect();
        let w = self.pick_version(v, def, &types);
        let place = self.read_var(v, e.span, false);
        Some(if w == v { place } else { TExpr::new(TK::Var(w), self.var_ty(w), e.span) })
    }

    /// A parameter of the type `b` cannot take a value of the type `a`, and no common type is at hand.
    pub(super) fn apart(&mut self, a: Ty, b: Ty) -> bool {
        let (a, b) = (self.t.shallow(a), self.t.shallow(b));
        if a == b || self.t.open_lit(a) && self.t.open_lit(b) {
            return false;
        }
        let kind = |s: &Self, t: Ty| if s.t.open_lit(t) { TyK::Int(IntKind::I64) } else { s.t.get(t) };
        match (kind(self, a), kind(self, b)) {
            _ if self.is_json(b) => false,
            (TyK::Var(_) | TyK::Error | TyK::Never | TyK::NoneT | TyK::Unit, _) | (_, TyK::Var(_) | TyK::Error | TyK::Never | TyK::NoneT | TyK::Unit) => false,
            _ if self.is_json(a) => true,
            (TyK::Optional(x), TyK::Optional(y)) => self.apart(x, y),
            (TyK::Optional(x), _) => self.apart(x, b),
            (_, TyK::Optional(y)) => self.apart(a, y),
            (TyK::Int(_), TyK::Int(_)) | (TyK::Float(_), TyK::Float(_)) | (TyK::Weak(_) | TyK::Step(_), _) | (_, TyK::Weak(_) | TyK::Step(_)) => false,
            (TyK::List(x), TyK::List(y)) | (TyK::Set(x), TyK::Set(y)) => self.apart(x, y),
            (TyK::Dict(k, x), TyK::Dict(l, y)) => self.apart(k, l) || self.apart(x, y),
            (TyK::Tuple(xs), TyK::Tuple(ys)) => xs.len() != ys.len() || xs.iter().zip(ys.iter()).any(|(x, y)| self.apart(*x, *y)),
            (TyK::Func(xs, r), TyK::Func(ys, q)) => xs.len() != ys.len() || self.apart(r, q) || xs.iter().zip(ys.iter()).any(|(x, y)| self.apart(*x, *y)),
            (TyK::Nom(c, xs), TyK::Nom(d, ys)) if c == d => xs.iter().zip(ys.iter()).any(|(x, y)| self.apart(*x, *y)),
            (TyK::Nom(..), TyK::Nom(..)) => {
                let mark = self.t.mark();
                let common = self.upcast_path(a, b).is_some() || self.join_types(a, b).is_some();
                self.t.rollback(mark);
                !common
            }
            (x, y) => x != y,
        }
    }
}
