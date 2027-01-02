//! `try: version.major = 5` with `except FrozenInstanceError:` shows what happens then. What the compiler
//! refuses elsewhere raises Python's error in such a place, and a warning says so.

use super::calls::{Av, CallArg};
use super::exprs::{block, str_lit};
use super::*;
use crate::attr_hooks::{CALL, GET};
use wear_syntax::ast::{ExprKind, Handler, TypeExprKind};

/// The error that Python raises.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Raised {
    Type,
    Attribute,
    Frozen,
    Name,
    Index,
    Value,
}

impl<'a> Checker<'a> {
    /// A handler of the function around this place names the error. With `wide` one for `Exception` counts, too: for
    /// what a class forbids on purpose, not for what may as well be a mistake.
    fn is_expected(&self, error: Raised, wide: bool) -> bool {
        let names: &[&str] = match error {
            Raised::Type => &["TypeError"],
            Raised::Attribute => &["AttributeError"],
            Raised::Name => &["NameError"],
            Raised::Index => &["IndexError", "LookupError"],
            Raised::Value => &["ValueError"],
            Raised::Frozen => &["AttributeError", "FrozenInstanceError"],
        };
        let takes = |h: &&Handler| {
            let named = |n: &str| names.contains(&n) || wide && matches!(n, "Exception" | "BaseException" | "Error");
            let mut last = h.types.iter().filter_map(|t| match &t.kind {
                TypeExprKind::Name { path, .. } => path.last(),
                _ => None,
            });
            h.types.is_empty() && wide || last.any(|n| named(&n.name))
        };
        if self.cxr().handlers.iter().any(takes) {
            return true;
        }
        // `__getattr__` is asked for a name: whoever asks knows what to do without it.
        let asked = self.ctxs[..=self.cur].iter().rev();
        let mut asked = asked.skip_while(|c| error == Raised::Attribute && self.is_hook(c.inst));
        self.is_hook(self.cxr().inst) && asked.next().is_some_and(|c| c.handlers.iter().any(takes))
    }

    /// `__getattr__` for one name.
    pub(super) fn is_hook(&self, i: InstId) -> bool {
        matches!(self.insts[i.ix()].kind, InstKind::Fn(f) if self.d.func(f).name().split_once(' ').is_some_and(|n| matches!(n.0, GET | CALL)))
    }

    /// The mistake `d`: a call that raises `error` with Python's text where a `try` waits for it, else the message.
    /// The type of the result, a `str`, has no meaning, see `mistake_as`.
    pub(super) fn mistake(&mut self, error: Raised, wide: bool, text: String, d: Diag, span: Span) -> TExpr {
        if self.cxr().env.is_std || !self.is_expected(error, wide) {
            self.diag(d);
            return TExpr::error(span);
        }
        // Python has the decorator from there, so only a program without the import lacks the class.
        let of_data = self.loaded.mods.iter().position(|m| m.is_std && m.name == "dataclasses");
        let (module, function, name) = match (error, of_data) {
            (Raised::Type, _) => (0, "__raise_type", "TypeError"),
            (Raised::Name, _) => (0, "__raise_name", "NameError"),
            (Raised::Index, _) => (0, "__raise_index", "IndexError"),
            (Raised::Value, _) => (0, "__raise_value", "ValueError"),
            (Raised::Frozen, Some(m)) => (m, "__raise_frozen", "FrozenInstanceError"),
            _ => (0, "__raise_attribute", "AttributeError"),
        };
        let fs = self.d.scopes[module].get(function).map(|e| e.funcs.clone()).unwrap_or_default();
        let d = Diag { severity: wear_syntax::diag::Severity::Warning, ..d };
        if !self.is_hook(self.cxr().inst) {
            self.diag(d.help(
                format!("the program raises `{name}` here, which an `except` of this function takes"),
                format!("program melempar `{name}` di sini, yang ditangkap `except` di fungsi ini"),
            ));
        }
        let args = vec![CallArg { name: None, value: Av::T(str_lit(&text, span)) }];
        let call = self.call_fns(&fs, None, &[], args, None, span);
        self.never_as(TExpr { ty: NEVER, ..call }, STR)
    }

    /// The expression comes from `mistake`, or from a `__getattr__` that does not know the name, and raises an error.
    pub(super) fn is_mistake(&self, x: &TExpr) -> bool {
        let TK::Block(ss, v) = &x.kind else { return false };
        let raises = |i: InstId| matches!(&self.insts[i.ix()].kind, InstKind::Fn(f)
            if self.d.func(*f).name().starts_with("__raise_") || self.insts[i.ix()].only_raises && self.d.func(*f).name().starts_with(GET));
        matches!(ss.last(), Some(TStmt { kind: TS::Expr(TExpr { kind: TK::Call(i, _) | TK::CallMethod(i, _), .. }), .. }) if raises(*i)) || self.is_mistake(v)
    }

    /// One that stands for a value of the type `ty`.
    pub(super) fn mistake_as(&mut self, x: TExpr, ty: Ty) -> TExpr {
        match x.kind {
            TK::Error => TExpr { ty, ..x },
            _ => self.never_as(x, ty),
        }
    }

    /// The same after evaluating `parts`.
    pub(super) fn mistake_with(&mut self, parts: Vec<TExpr>, error: Raised, text: String, d: Diag, span: Span) -> TExpr {
        let x = self.mistake(error, false, text, d, span);
        if matches!(x.kind, TK::Error) {
            return x;
        }
        let first = parts.into_iter().filter(|p| !p.is_simple()).map(|p| TStmt { span: p.span, kind: TS::Expr(p) }).collect();
        block(first, x)
    }

    /// `type(x).__name__` for a value of this type.
    pub(super) fn python_name(&self, ty: Ty) -> String {
        match self.t.get(ty) {
            TyK::Int(_) => "int".into(),
            TyK::Float(_) => "float".into(),
            TyK::List(_) => "list".into(),
            TyK::Dict(..) => "dict".into(),
            TyK::Set(_) => "set".into(),
            TyK::Tuple(_) => "tuple".into(),
            TyK::NoneT => "NoneType".into(),
            TyK::Func(..) => "function".into(),
            TyK::Optional(t) => self.python_name(t),
            _ if self.t.open_lit(ty) => "int".into(),
            _ if self.is_generator(ty) => "generator".into(),
            TyK::Nom(d, _) => self.d.ty(d).name.to_string(),
            _ => self.show(ty),
        }
    }

    /// `len(5)`, `sum(5)` and `abs("x")` where a `try` waits for a TypeError. Elsewhere the library itself refuses them.
    pub(super) fn refused_by_library(&mut self, en: &crate::decls::Entry, name: &str, args: &[CallArg<'a>], span: Span) -> Option<TExpr> {
        let [CallArg { name: None, value: Av::E(e) }] = args else { return None };
        let plain = matches!(e.kind, ExprKind::Name(_) | ExprKind::Attr { .. } | ExprKind::Index { .. } | ExprKind::Int(_) | ExprKind::Float(_) | ExprKind::None);
        let walks = matches!(name, "sum" | "sorted" | "list" | "tuple" | "set" | "frozenset" | "min" | "max" | "any" | "all" | "enumerate" | "iter" | "reversed");
        let same = |own: &crate::decls::Entry| own.funcs[..] == en.funcs[..] && own.ty == en.ty;
        let known = self.d.scopes[0].get(name).is_some_and(same);
        if !plain || !(walks || matches!(name, "len" | "abs")) || !known || self.cxr().env.is_std || !self.is_expected(Raised::Type, false) {
            return None;
        }
        let before = self.moment();
        let x = self.expr(e, None);
        let ty = self.t.shallow(x.ty);
        self.go_back(&before);
        let (kind, shown) = (self.t.get(ty), self.python_name(ty));
        let number = matches!(kind, TyK::Int(_) | TyK::Float(_) | TyK::Bool) || self.t.open_lit(ty);
        let (text, result) = match name {
            "len" if number || matches!(kind, TyK::NoneT | TyK::Func(..)) => (format!("object of type '{shown}' has no len()"), INT),
            "abs" if matches!(kind, TyK::Str | TyK::NoneT | TyK::List(_) | TyK::Dict(..) | TyK::Set(_) | TyK::Tuple(_)) => (format!("bad operand type for abs(): '{shown}'"), INT),
            "len" | "abs" => return None,
            _ if number || matches!(kind, TyK::NoneT | TyK::Func(..)) => {
                let what = if name == "reversed" { "reversible" } else { "iterable" };
                (format!("'{shown}' object is not {what}"), STR)
            }
            _ => return None,
        };
        let d = Diag::error(span, format!("`{name}()` does not take `{}`", self.show(ty)), format!("`{name}()` tidak menerima `{}`", self.show(ty)));
        let r = self.mistake(Raised::Type, false, text, d, span);
        Some(self.mistake_as(r, result))
    }

    /// What Python says about `a sign b`.
    pub(super) fn operand_text(&self, sign: &str, a: Ty, b: Ty) -> String {
        let (x, y) = (self.python_name(a), self.python_name(b));
        let is_seq = |n: &str| matches!(n, "str" | "list" | "tuple");
        match sign {
            "+" if is_seq(&x) => format!("can only concatenate {x} (not \"{y}\") to {x}"),
            "*" if is_seq(&x) => format!("can't multiply sequence by non-int of type '{y}'"),
            "*" if is_seq(&y) => format!("can't multiply sequence by non-int of type '{x}'"),
            "**" => format!("unsupported operand type(s) for ** or pow(): '{x}' and '{y}'"),
            "<" | "<=" | ">" | ">=" => format!("'{sign}' not supported between instances of '{x}' and '{y}'"),
            _ => format!("unsupported operand type(s) for {sign}: '{x}' and '{y}'"),
        }
    }

    /// The mistake is in the arguments: the call as a whole raises the error.
    pub(super) fn wrong_call(&mut self, text: String, d: Diag, span: Span) {
        let x = self.mistake(Raised::Type, false, text, d, span);
        if !matches!(x.kind, TK::Error) {
            self.cx().miscounted = Some(x);
        }
    }

    /// `Dog.__init__` for the function that is called, and whether it has a `self`.
    pub(super) fn called_name(&self, name: &str) -> (String, usize) {
        let Some(f) = self.cxr().called else { return (name.into(), 0) };
        let decl = self.d.func(f);
        let own = &decl.def.name.name;
        match decl.owner {
            FnOwner::Type(d) if self.d.ty(d).name.contains(crate::rebind::MARK) => (name.into(), 0),
            FnOwner::Type(d) => (format!("{}.{own}", self.d.ty(d).name), usize::from(decl.has_self())),
            _ => (own.to_string(), 0),
        }
    }

    pub(super) fn too_many_text(&self, name: &str, least: usize, most: usize, given: usize) -> String {
        let (name, me) = self.called_name(name);
        let (least, most, given) = (least + me, most + me, given + me);
        let takes = if least == most { most.to_string() } else { format!("from {least} to {most}") };
        let s = if least == 1 && most == 1 { "" } else { "s" };
        let were = if given == 1 { "was" } else { "were" };
        format!("{name}() takes {takes} positional argument{s} but {given} {were} given")
    }

    pub(super) fn missing_text(&self, name: &str, missing: Vec<&str>) -> String {
        let quoted: Vec<String> = missing.iter().map(|m| format!("'{m}'")).collect();
        let list = match &quoted[..] {
            [a, b] => format!("{a} and {b}"),
            [first @ .., last] if !first.is_empty() => format!("{}, and {last}", first.join(", ")),
            all => all.join(", "),
        };
        let s = if quoted.len() == 1 { "" } else { "s" };
        format!("{}() missing {} required positional argument{s}: {list}", self.called_name(name).0, quoted.len())
    }
}
