//! Methods named through their type, as in Python: `str.upper(s)`, `Base.greet(self)`.

use super::calls::{Av, CallArg};
use super::infer::Why;
use super::*;
use wear_syntax::ast::{Expr, Ident};

impl<'a> Checker<'a> {
    /// `str.upper(s)`, `dict.fromkeys(xs)`
    pub(super) fn basic_type_call(
        &mut self,
        obj: &'a Expr,
        name: &'a Ident,
        args: &mut Vec<CallArg<'a>>,
        want: Option<Ty>,
        span: Span,
    ) -> Option<TExpr> {
        let ty = self.basic_type(obj)?;
        if matches!(self.t.get(ty), TyK::Dict(..)) && &*name.name == "fromkeys" {
            let args = std::mem::take(args);
            let fs = self.d.scopes[0].get("__dict_fromkeys").map(|e| e.funcs.clone()).unwrap_or_default();
            return Some(self.call_fns(&fs, None, &[], args, want, span));
        }
        // `set.union(*groups)`
        if matches!(self.t.get(ty), TyK::Set(_)) && matches!(args.first(), Some(CallArg { value: Av::Rest(..), .. })) {
            let all = match &*name.name {
                "union" => "__union_of",
                "intersection" => "__intersection_of",
                _ => return None,
            };
            let sets = self.pack(Self::arg_pieces(std::mem::take(args)), None, span);
            return Some(self.prelude_call(all, vec![sets], span));
        }
        let (f, owner) = self.method_for(ty, &name.name, args)?;
        if self.d.func(f).is_static {
            return Some(self.call_fn(f, Some(owner), None, &[], std::mem::take(args), want, span));
        }
        self.unbound_call(ty, name, args, want, span)
    }

    /// `found.union(xs, range(3))` and `set().union(*groups)`: any values that can be iterated.
    pub(super) fn set_call(
        &mut self,
        o: &TExpr,
        name: &str,
        at: Span,
        mut args: Vec<CallArg<'a>>,
        span: Span,
    ) -> Result<TExpr, Vec<CallArg<'a>>> {
        if !matches!(name, "union" | "intersection" | "difference" | "update") || args.iter().any(|a| a.name.is_some()) {
            return Err(args);
        }
        let ty = self.concrete(o.ty);
        let frozen = matches!(self.t.get(ty), TyK::Nom(d, _) if self.d.scopes[0].get("frozenset").and_then(|e| e.ty) == Some(d));
        let has_rest = args.iter().any(|a| matches!(a.value, Av::Rest(..)));
        if !(frozen || matches!(self.t.get(ty), TyK::Set(_))) || args.len() < 2 && !has_rest {
            return Err(args);
        }
        if has_rest {
            let sets = self.pack(Self::arg_pieces(args), None, span);
            let r = self.prelude_call(&format!("__{name}_all"), vec![o.clone(), sets], span);
            return Ok(if frozen { self.coerce(r, ty, &Why::Value) } else { r });
        }
        let last = args.pop();
        let one = |s: &mut Self, r: TExpr, a: CallArg<'a>| s.method_call(r, name, at, vec![a], None, span);
        if name == "update" {
            let (mut ss, r) = self.hoist(o.clone(), "s");
            for a in args {
                let x = one(self, r.clone(), a);
                ss.push(TStmt { kind: TS::Expr(x), span });
            }
            let last = last.map(|a| one(self, r, a)).unwrap_or_else(|| TExpr::error(span));
            return Ok(super::exprs::block(ss, last));
        }
        Ok(args.into_iter().chain(last).fold(o.clone(), |r, a| one(self, r, a)))
    }

    /// `Type.method(obj, ...)`. None: there is no object among the arguments.
    pub(super) fn unbound_call(
        &mut self,
        ty: Ty,
        name: &'a Ident,
        args: &mut Vec<CallArg<'a>>,
        want: Option<Ty>,
        span: Span,
    ) -> Option<TExpr> {
        if !matches!(args.first(), Some(CallArg { name: None, value: Av::E(_) | Av::T(_) })) {
            return None;
        }
        let me = self.av(&args[0].value, Some(ty));
        // Objects of `class D(A, B)` have their own `A.name`.
        let class = match self.t.get(ty) {
            TyK::Nom(d, _) if self.d.has_links(d) => Some(d),
            _ => None,
        };
        let line = class.filter(|_| self.is_class(me.ty)).and_then(|d| self.in_line(me.ty, d));
        if let Some(at) = line.filter(|t| self.d_of(*t) != class) {
            let rest = args.split_off(1);
            let (f, owner) = self.method_for(at, &name.name, &rest)?;
            let me = self.upcast_to(me, owner);
            return Some(Self::devirtualize(self.call_fn(f, Some(owner), Some(me), &[], rest, want, span)));
        }
        let me = self.coerce(me, ty, &Why::Arg { func: name.name.to_string(), param: "self".into() });
        let rest = args.split_off(1);
        let r = self.method_call(me, &name.name, name.span, rest, want, span);
        Some(if class.is_none() { Self::devirtualize(r) } else { r })
    }
}
