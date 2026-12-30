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
}
