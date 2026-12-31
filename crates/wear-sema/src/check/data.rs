//! `dataclasses.replace(x, a=1)` and `dataclasses.asdict(x)`. They work on the fields of the type of `x`.

use super::calls::{Av, CallArg};
use super::exprs::*;
use super::*;
use wear_syntax::ast::Ident;

impl<'a> Checker<'a> {
    /// The object of such a call and its fields.
    fn data_object(&mut self, name: &str, args: &mut Vec<CallArg<'a>>, span: Span) -> Option<(TBlock, TExpr)> {
        let first = args.iter().position(|a| a.name.is_none());
        let Some(i) = first else {
            self.check_only(args);
            self.err(span, format!("`{name}` needs an object"), format!("`{name}` memerlukan sebuah objek"));
            return None;
        };
        let x = self.av(&args.remove(i).value, None);
        let ty = self.concrete(x.ty);
        if matches!(self.t.get(ty), TyK::Error) {
            self.check_only(args);
            return None;
        }
        if self.find_method(ty, "__is_data", Some(0)).is_none() {
            self.check_only(args);
            let shown = self.show(ty);
            self.diag(
                Diag::error(x.span, format!("`{name}` needs an object of a data class, not `{shown}`"), format!("`{name}` memerlukan objek kelas data, bukan `{shown}`"))
                    .help("write `@dataclass` above the class", "tulis `@dataclass` di atas kelasnya"),
            );
            return None;
        }
        Some(if x.is_simple() { (vec![], TExpr { ty, ..x }) } else { self.hoist(TExpr { ty, ..x }, "x") })
    }

    fn one_object(&mut self, name: &str, span: Span) {
        let (en, id) = if name == "replace" {
            ("; new values are written with their names, for example `x=1`", "; nilai baru ditulis dengan namanya, misalnya `x=1`")
        } else {
            ("", "")
        };
        self.err(span, format!("`{name}` takes one object{en}"), format!("`{name}` menerima satu objek{id}"));
    }

    /// `replace(x, a=1)`: a new object with the fields of `x`, except for those that are named.
    pub(super) fn data_replace(&mut self, name: &str, mut args: Vec<CallArg<'a>>, span: Span) -> TExpr {
        let Some((setup, x)) = self.data_object(name, &mut args, span) else { return TExpr::error(span) };
        let params: Vec<Name> = match self.find_method(x.ty, "__init__", None) {
            Some((f, _)) => self.d.func(f).def.params.iter().skip(1).map(|p| p.name.name.clone()).collect(),
            None => self.fields(x.ty).into_iter().map(|f| f.0).collect(),
        };
        let mut all = vec![];
        for p in params {
            let given = args.iter().position(|a| a.name.is_some_and(|n| n.name == p));
            let value = match given {
                Some(i) => args.remove(i).value,
                None => Av::T(self.field_of(x.clone(), &Ident { name: p, span }, span, None)),
            };
            all.push(CallArg { name: None, value });
        }
        if let Some(a) = args.first() {
            let shown = self.show(x.ty);
            match a.name {
                Some(n) => self.err(n.span, format!("`{shown}` has no field `{}`", n.name), format!("`{shown}` tidak punya field `{}`", n.name)),
                None => self.one_object(name, span),
            }
            self.check_only(&args);
            return TExpr { ty: x.ty, ..TExpr::error(span) };
        }
        let r = self.construct_from(x.ty, all, span);
        block(setup, r)
    }

    /// `dict(a=1, b=2)`, `Counter(a=3)`, `d.update(a=1)`: the arguments with names become one dict.
    pub(super) fn named_as_dict(&mut self, args: Vec<CallArg<'a>>, span: Span) -> Vec<CallArg<'a>> {
        let (named, mut args): (Vec<_>, Vec<_>) = args.into_iter().partition(|a| a.name.is_some());
        let mut items = vec![];
        let mut common: Option<Ty> = None;
        for a in named {
            let Some(n) = a.name else { continue };
            let v = self.av(&a.value, common);
            let v = self.require_value(v);
            let joined = match common {
                None => Some(v.ty),
                Some(c) => self.join_types(c, v.ty).or_else(|| self.mixed_type()),
            };
            let Some(joined) = joined else {
                let (a, b) = (self.show(common.unwrap_or(v.ty)), self.show(v.ty));
                self.err(
                    v.span,
                    format!("entries must have one type: `{a}` and `{b}` do not go together"),
                    format!("isi dict berbeda tipe: `{a}` dan `{b}`"),
                );
                continue;
            };
            common = Some(joined);
            items.push((str_lit(&n.name, n.span), v));
        }
        let common = common.unwrap_or(INT);
        let items = items.into_iter().map(|(k, v)| (k, self.coerce(v, common, &Why::Element))).collect();
        let ty = self.t.dict(STR, common);
        args.push(CallArg { name: None, value: Av::T(TExpr::new(TK::DictLit(items), ty, span)) });
        args
    }

    /// A class of the library that takes the names of arguments as keys, as `dict` does.
    pub(super) fn takes_names(&mut self, ty: Ty) -> bool {
        match self.t.get(ty) {
            TyK::Dict(..) => true,
            TyK::Nom(d, _) => {
                let t = self.d.ty(d);
                matches!(&*t.name, "Counter" | "OrderedDict" | "DefaultDict" | "ChainMap") && self.loaded.mods[t.module.0 as usize].is_std
            }
            _ => false,
        }
    }

    /// `asdict(x)`: names and values of the fields; data classes inside them become dicts too.
    pub(super) fn data_dict(&mut self, name: &str, mut args: Vec<CallArg<'a>>, span: Span) -> TExpr {
        let Some((setup, x)) = self.data_object(name, &mut args, span) else { return TExpr::error(span) };
        if !args.is_empty() {
            self.one_object(name, span);
            self.check_only(&args);
            return TExpr::error(span);
        }
        let mut items = vec![];
        let mut common: Option<Ty> = None;
        for (n, _) in self.fields(x.ty) {
            let v = self.field_of(x.clone(), &Ident { name: n.clone(), span }, span, None);
            let v = self.prelude_call("__data_value", vec![v], span);
            let t = self.concrete(v.ty);
            if matches!(self.t.get(t), TyK::Error) {
                return TExpr::error(span);
            }
            let joined = match common {
                None => Some(t),
                Some(c) => self.join_types(c, t).or_else(|| self.mixed_type()),
            };
            let Some(joined) = joined else {
                let (a, b) = (self.show(common.unwrap_or(t)), self.show(t));
                self.diag(
                    Diag::error(
                        span,
                        format!("the fields have different types (`{a}` and `{b}`), but the values of a dict have one"),
                        format!("tipe field-nya berbeda (`{a}` dan `{b}`), sedangkan nilai dict bertipe satu"),
                    )
                    .help("write `import json` at the top: then the values are `Json`", "tulis `import json` di atas: nilainya lalu bertipe `Json`"),
                );
                return TExpr::error(span);
            };
            common = Some(joined);
            items.push((str_lit(&n, span), v));
        }
        let common = common.unwrap_or(INT);
        let items = items.into_iter().map(|(k, v)| (k, self.coerce(v, common, &Why::Element))).collect();
        let ty = self.t.dict(STR, common);
        block(setup, TExpr::new(TK::DictLit(items), ty, span))
    }
}
