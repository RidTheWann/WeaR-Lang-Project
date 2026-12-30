//! Methods named through their type, as in Python: `str.upper(s)`, `Base.greet(self)`,
//! `sorted(words, key=str.lower)`.

use super::calls::{Av, CallArg};
use super::exprs::*;
use super::infer::Why;
use super::*;
use wear_syntax::ast::{Expr, ExprKind, Ident, TypeExpr, TypeExprKind};

impl<'a> Checker<'a> {
    /// `str`, `list`, ..., unless the program uses the name for something else.
    fn basic_type(&mut self, e: &Expr) -> Option<Ty> {
        let ExprKind::Name(n) = &e.kind else { return None };
        if !is_basic_type(n) {
            return None;
        }
        let Res::Entry(en) = self.resolve(n) else { return None };
        let own = en.var.is_some() || en.ty.is_some() || en.alias.is_some() || en.module.is_some();
        if own || en.funcs.iter().any(|f| !self.d.func(*f).is_std) {
            return None;
        }
        let path = vec![Ident { name: n.clone(), span: e.span }];
        let te = TypeExpr { kind: TypeExprKind::Name { path, args: vec![] }, span: e.span };
        Some(self.lower_type(&te))
    }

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
        let (f, owner) = self.method_for(ty, &name.name, args)?;
        if self.d.func(f).is_static {
            return Some(self.call_fn(f, Some(owner), None, &[], std::mem::take(args), want, span));
        }
        self.unbound_call(ty, name, args, want, span)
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
        let me = self.coerce(me, ty, &Why::Arg { func: name.name.to_string(), param: "self".into() });
        let rest = args.split_off(1);
        let r = self.method_call(me, &name.name, name.span, rest, want, span);
        Some(Self::devirtualize(r))
    }

    /// `str.lower` as a value
    pub(super) fn unbound_value(&mut self, obj: &Expr, name: &Ident, want: Option<Ty>, span: Span) -> Option<TExpr> {
        let ty = self.basic_type(obj)?;
        let (f, _) = self.find_method(ty, &name.name, None)?;
        if self.d.func(f).is_static {
            return None;
        }
        Some(self.lambda(LamSrc::Unbound(ty, name.name.clone()), want, span))
    }
}
