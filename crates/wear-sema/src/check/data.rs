//! `dataclasses.replace(x, a=1)`, `asdict(x)`, `astuple(x)`, `fields(x)` and `is_dataclass(x)`. They work on the fields of the type of `x`.

use super::calls::{Av, CallArg};
use super::exprs::*;
use super::*;
use wear_ir::{BinOp as Op2, Builtin};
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
        if matches!(self.t.kind_ref(ty), TyK::Error) {
            self.check_only(args);
            return None;
        }
        let any = matches!(name, "asdict" | "fields") && self.is_json(ty);
        if !any && !self.may_be_data(ty) {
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

    /// `fields(User)`: the class itself.
    fn class_named(&mut self, args: &[CallArg<'a>]) -> Option<Ty> {
        let [CallArg { name: None, value: Av::E(e) }] = args else { return None };
        let d = self.static_entry(e)?.ty?;
        Some(self.open_type(d, None, e.span))
    }

    /// `fields(User)` and `fields(user)`: objects with the name and the type of each field.
    pub(super) fn field_list(&mut self, mut args: Vec<CallArg<'a>>, span: Span) -> TExpr {
        if let Some(ty) = self.class_named(&args).filter(|t| self.may_be_data(*t)) {
            return self.fields_of_class(ty, span);
        }
        let Some((setup, x)) = self.data_object("fields", &mut args, span) else { return TExpr::error(span) };
        if self.is_json(x.ty) {
            return block(setup, self.method_call_typed(x, "__fields", vec![], span));
        }
        let r = self.by_data_class(x, "fields", false, span, |s, x, _| s.fields_of_class(x.ty, span));
        block(setup, r)
    }

    fn fields_of_class(&mut self, ty: Ty, span: Span) -> TExpr {
        let (mut names, mut types) = (vec![], vec![]);
        for (n, t) in self.data_fields(ty) {
            names.push(str_lit(&n, span));
            let t = self.concrete(t);
            let shown = self.show(t);
            types.push(str_lit(&shown, span));
        }
        let texts = self.t.list(STR);
        let list = |xs| TExpr::new(TK::ListLit(xs), texts, span);
        self.prelude_call("__field_list", vec![list(names), list(types)], span)
    }

    /// `is_dataclass(x)` for a class or an object.
    pub(super) fn data_test(&mut self, e: &'a ast::Expr, span: Span) -> Cond {
        let is_data = |s: &mut Self, t: Ty| s.find_method(t, "__is_data", Some(0)).is_some();
        if let Some(d) = self.static_entry(e).and_then(|en| en.ty) {
            let ty = self.open_type(d, None, e.span);
            let known = is_data(self, ty);
            return self.known_test(boolean(known, span), known, span);
        }
        let x = self.expr(e, None);
        let ty = self.concrete(x.ty);
        let here = self.cxr().flow.clone();
        let open = |expr| Cond { expr, yes: here.clone(), no: here.clone(), known: None };
        if self.t.open_var(ty).is_some() && self.put_off(ty, e.span) {
            return open(boolean(false, span));
        }
        if self.is_json(ty) {
            return open(self.method_call_typed(x, "__holds_data", vec![], span));
        }
        let kinds = self.data_kinds(ty, false);
        let mut made: Vec<(Ty, TExpr)> = kinds.iter().map(|t| (*t, boolean(is_data(self, *t), span))).collect();
        let (_, base) = made.remove(0);
        if made.is_empty() {
            let known = is_data(self, ty);
            return self.known_test(x, known, span);
        }
        let (setup, x) = self.hoist(TExpr { ty, ..x }, "x");
        open(self.choose_by_class(setup, x, made, base, span))
    }

    /// The fields a data class knows as such: with a type, and not those of a base class that is no
    /// data class. For other classes all of them.
    pub(super) fn data_fields(&mut self, ty: Ty) -> Vec<(Name, Ty)> {
        let all: Vec<(Name, Ty)> = self.fields(ty);
        let &TyK::Nom(d, _) = self.t.kind_ref(ty) else { return all };
        if self.d.find_method(d, "__is_data").is_none() {
            return all;
        }
        let line = std::iter::successors(Some(d), |d| self.d.ty(*d).base_decl).map(|d| self.d.ty(d));
        let known: Vec<&Name> = line
            .filter(|t| t.methods.contains_key("__is_data"))
            .flat_map(|t| t.fields.iter().filter(|f| f.ty.is_some()).map(|f| &f.name))
            .collect();
        all.into_iter().filter(|f| known.contains(&&f.0)).map(|f| (crate::attr_props::shown(&f.0).into(), f.1)).collect()
    }

    pub(super) fn one_object(&mut self, name: &str, span: Span) {
        let (en, id) = if name == "replace" {
            ("; new values are written with their names, for example `x=1`", "; nilai baru ditulis dengan namanya, misalnya `x=1`")
        } else {
            ("", "")
        };
        self.err(span, format!("`{name}` takes one object{en}"), format!("`{name}` menerima satu objek{id}"));
    }

    /// `replace(x, a=1)`: a new object with the fields of `x`, except for those that are named.
    pub(super) fn data_replace(&mut self, name: &str, mut args: Vec<CallArg<'a>>, span: Span) -> TExpr {
        let Some((mut setup, x)) = self.data_object(name, &mut args, span) else { return TExpr::error(span) };
        let mut kinds = if self.is_class(x.ty) { self.classes_below(x.ty) } else { vec![] };
        kinds.retain(|t| self.may_have_objects(*t));
        // A mistake for every class.
        let fits = |s: &mut Self, t: Ty| s.no_such_field(&TExpr { ty: t, ..x.clone() }, &args).is_none();
        let some_fit = fits(self, x.ty) || kinds.iter().any(|t| fits(self, *t));
        if kinds.is_empty() || !some_fit {
            let r = self.replace_fields(name, x, args, span);
            return block(setup, r);
        }
        let args = self.held_args(args, &mut setup);
        let ty = x.ty;
        let r = self.by_data_class(x, name, true, span, |s, x, _| match s.no_such_field(&x, &args) {
            Some(text) => s.raise_type(&text, span),
            None => {
                let new = s.replace_fields(name, x, args.clone(), span);
                s.upcast_to(new, ty)
            }
        });
        block(setup, r)
    }

    fn replace_fields(&mut self, name: &str, x: TExpr, mut args: Vec<CallArg<'a>>, span: Span) -> TExpr {
        // Parameters behind `*` are passed by name.
        let params: Vec<(Name, Option<&'a Ident>)> = match self.find_method(x.ty, "__init__", None) {
            Some((f, _)) => {
                let def = self.d.func(f).def;
                def.params.iter().skip(1).map(|p| (p.name.name.clone(), p.named.then_some(&p.name))).collect()
            }
            None => self.data_fields(x.ty).into_iter().map(|f| (f.0, None)).collect(),
        };
        let mut all = vec![];
        for (p, by_name) in params {
            let given = args.iter().position(|a| a.name.is_some_and(|n| n.name == p));
            let value = match given {
                Some(i) => args.remove(i).value,
                None => Av::T(self.field_of(x.clone(), &Ident { name: p, span }, span, None)),
            };
            all.push(CallArg { name: by_name, value });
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
        self.construct_from(x.ty, all, span)
    }

    /// `dict(a=1, b=2)`, `Counter(a=3)`, `d.update(a=1)`: the arguments with names become one dict.
    pub(super) fn named_as_dict(&mut self, args: Vec<CallArg<'a>>, span: Span) -> Vec<CallArg<'a>> {
        let (named, mut args): (Vec<_>, Vec<_>) = args.into_iter().partition(|a| a.name.is_some());
        let mut items = vec![];
        let mut common: Option<Ty> = None;
        let mut parts: Vec<TExpr> = vec![];
        // `super().__init__(*args, **kwargs)`: a dict or pairs, or nothing.
        if let [CallArg { value: Av::Rest(xs, _), .. }] = &args[..] {
            let xs = xs.clone();
            let TyK::List(item) = self.kind(xs.ty) else { return args.into_iter().chain(named).collect() };
            let empty = match self.kind(item) {
                TyK::Var(_) => None,
                TyK::List(_) => Some(TK::ListLit(vec![])),
                TyK::Dict(..) => Some(TK::DictLit(vec![])),
                _ => return args.into_iter().chain(named).collect(),
            };
            args.clear();
            if let Some(empty) = empty {
                let first = TExpr::new(TK::Index(xs.clone().boxed(), int_lit(0, span).boxed(), false), item, span);
                let none = binary(Op2::Eq, builtin(Builtin::ListLen, vec![xs], INT, span), int_lit(0, span));
                let value = TExpr::new(TK::Cond(none.boxed(), TExpr::new(empty, item, span).boxed(), first.boxed()), item, span);
                args.push(CallArg { name: None, value: Av::T(value) });
            }
            if named.is_empty() {
                return args;
            }
        }
        for a in named {
            let Some(n) = a.name else { continue };
            if a.is_named_rest() {
                // `dict(a=1, **d)`
                let own = common.unwrap_or(ERROR);
                let items = std::mem::take(&mut items);
                if let Some(c) = common {
                    let items = self.entries(items, c);
                    let ty = self.t.dict(STR, own);
                    parts.push(TExpr::new(TK::DictLit(items), ty, span));
                }
                parts.extend(if let Av::T(d) = a.value { Some(d) } else { None });
                common = None;
                continue;
            }
            let v = match &a.value {
                // `dict(hi=lambda me: me, add=lambda me, a: a)`: as in a literal, a function may have other parameters.
                Av::E(x) => self.entry(x, common),
                value => self.av(value, common),
            };
            let v = self.require_value(v);
            let joined = match common {
                None => Some(v.ty),
                Some(c) => self.join_parts(c, v.ty, v.span),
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
        if common.is_some() || parts.is_empty() {
            let common = common.unwrap_or(INT);
            let items = self.entries(items, common);
            let ty = self.t.dict(STR, common);
            parts.push(TExpr::new(TK::DictLit(items), ty, span));
        }
        // `d | e` gives a new dict, a single one is copied.
        let first = parts.remove(0);
        let first = if matches!(first.kind, TK::DictLit(_)) { first } else { self.prelude_call("dict", vec![first], span) };
        let all = parts.into_iter().fold(first, |a, b| self.binary(ast::BinOp::BitOr, a, b, span));
        args.push(CallArg { name: None, value: Av::T(all) });
        args
    }

    fn entries(&mut self, items: Vec<(TExpr, TExpr)>, ty: Ty) -> Vec<(TExpr, TExpr)> {
        items.into_iter().map(|(k, v)| (k, self.coerce(v, ty, &Why::Element))).collect()
    }

    /// A class of the library that takes the names of arguments as keys, as `dict` does.
    pub(super) fn takes_names(&mut self, ty: Ty, method: &str) -> bool {
        match self.t.get(ty) {
            TyK::Dict(..) => true,
            TyK::Nom(..) => {
                // `class Settings(dict)` has the method of its base class.
                let owner = self.find_method(ty, method, None).map_or(ty, |f| f.1);
                let &TyK::Nom(d, _) = self.t.kind_ref(owner) else { return false };
                let t = self.d.ty(d);
                matches!(&*t.name, "Counter" | "OrderedDict" | "defaultdict" | "ChainMap" | "UserDict" | "_Dict") && self.loaded.mods[t.module.0 as usize].is_std
            }
            _ => false,
        }
    }

    /// `asdict(x)`: names and values of the fields; data classes inside them become dicts too.
    /// In the library `__asdict(x, sample)` turns every value into the type of `sample` with its `__from__`,
    /// or calls its method `__each` for them.
    pub(super) fn data_dict(&mut self, name: &str, mut args: Vec<CallArg<'a>>, span: Span) -> TExpr {
        let Some((mut setup, x)) = self.data_object(name, &mut args, span) else { return TExpr::error(span) };
        let mut each = None;
        let wanted = match &args[..] {
            [sample] if self.cxr().env.is_std => {
                let sample = self.av(&sample.value, None);
                if self.find_method(sample.ty, "__each", Some(1)).is_some() {
                    let (more, sample) = self.hoist(sample, "each");
                    setup.extend(more);
                    each = Some(sample);
                    None
                } else {
                    Some(sample.ty)
                }
            }
            [] => None,
            _ => {
                self.one_object(name, span);
                self.check_only(&args);
                return TExpr::error(span);
            }
        };
        if self.is_json(x.ty) {
            let all = self.method_call_typed(x, "__as_data", vec![], span);
            return block(setup, all);
        }
        let r = self.by_data_class(x, name, false, span, |s, x, common| s.fields_as_dict(x, each.as_ref(), wanted, common, span));
        block(setup, r)
    }

    /// The fields of `x` with their values: what `each` makes of them, as they are if they are all `wanted`, else with
    /// data classes as dicts.
    fn fields_as_dict(&mut self, x: TExpr, each: Option<&TExpr>, mut wanted: Option<Ty>, common: Option<Ty>, span: Span) -> TExpr {
        let mut items = vec![];
        let mixed = self.mixed_type();
        let all = wanted.is_some() || each.is_some();
        let mut common = wanted.or(common);
        let fields = if all { self.fields(x.ty) } else { self.data_fields(x.ty) };
        for (n, _) in fields {
            let mut v = self.field_of(x.clone(), &Ident { name: n.clone(), span }, span, None);
            if let Some(each) = each {
                v = self.method_call_typed(each.clone(), "__each", vec![v], span);
                wanted = Some(v.ty);
                common = wanted;
            }
            if wanted.is_some() {
                items.push((str_lit(&n, span), v));
                continue;
            }
            let v = self.data_part("__data_value", v, span);
            let t = self.concrete(v.ty);
            if matches!(self.t.kind_ref(t), TyK::Error) {
                return TExpr::error(span);
            }
            let joined = match common {
                None => Some(t),
                // `none` in JSON is a `Json`.
                Some(c) if mixed.is_some_and(|m| self.t.zonk(c) == m) => mixed,
                Some(c) => match self.join_types(c, t) {
                    Some(j) if mixed.is_none_or(|m| self.t.optional(m) != self.t.zonk(j)) => Some(j),
                    _ => mixed.or_else(|| self.mixed(c, t, span)),
                },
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
        TExpr::new(TK::DictLit(items), ty, span)
    }

    /// `manager: Optional["User"]` in `User`: a function that is still being checked gives this part.
    fn settle_data(&mut self, part: &TExpr, from: Ty) {
        if self.t.open_var(part.ty).is_none() {
            return;
        }
        if let Some(t) = self.mixed_type().and_then(|m| self.data_type(from, m)) {
            self.t.unify(part.ty, t);
        }
    }

    /// The type that `from` has in the result of `asdict`, where all dicts have mixed values.
    fn data_type(&mut self, from: Ty, mixed: Ty) -> Option<Ty> {
        let from = self.concrete(from);
        Some(match self.t.get(from) {
            TyK::List(t) => {
                let t = self.data_type(t, mixed)?;
                self.t.list(t)
            }
            TyK::Optional(t) => {
                let t = self.data_type(t, mixed)?;
                self.t.optional(t)
            }
            TyK::Dict(k, v) => {
                let v = self.data_type(v, mixed)?;
                self.t.dict(k, v)
            }
            TyK::Nom(..) if self.find_method(from, "__is_data", Some(0)).is_some() => self.t.dict(STR, mixed),
            TyK::Nom(..) => match self.long_tuple(from) {
                Some(t) => {
                    let t = self.data_type(t, mixed)?;
                    self.long_type(t)?
                }
                None => from,
            },
            _ => from,
        })
    }

    /// The value of a field in the result; none stays none.
    fn data_part(&mut self, with: &str, v: TExpr, span: Span) -> TExpr {
        let ty = self.concrete(v.ty);
        let &TyK::Optional(t) = self.t.kind_ref(ty) else {
            let part = self.prelude_call(with, vec![v], span);
            self.settle_data(&part, ty);
            return part;
        };
        let (setup, v) = self.hoist(v, "v");
        let part = self.prelude_call(with, vec![unwrap(v.clone(), t, false)], span);
        self.settle_data(&part, t);
        let to = self.concrete(part.ty);
        if matches!(self.t.kind_ref(to), TyK::Error) {
            return part;
        }
        let ty = self.t.optional(to);
        let part = self.coerce(part, ty, &Why::Value);
        let none = TExpr::new(TK::None, ty, span);
        block(setup, TExpr::new(TK::Cond(is_none(v).boxed(), none.boxed(), part.boxed()), ty, span))
    }

    /// `astuple(x)`: the values of the fields; data classes inside them become tuples too.
    pub(super) fn data_tuple(&mut self, mut args: Vec<CallArg<'a>>, span: Span) -> TExpr {
        let Some((setup, x)) = self.data_object("astuple", &mut args, span) else { return TExpr::error(span) };
        if !args.is_empty() {
            self.one_object("astuple", span);
            self.check_only(&args);
            return TExpr::error(span);
        }
        let r = self.by_data_class(x, "astuple", false, span, |s, x, common| {
            let mut items = vec![];
            for (n, _) in s.data_fields(x.ty) {
                let v = s.field_of(x.clone(), &Ident { name: n, span }, span, None);
                items.push(s.data_part("__tuple_value", v, span));
            }
            let all = s.tuple_lit(items, span);
            // `tuple[Json, ...]` where the classes have other fields.
            match common.and_then(|t| s.long_type(t)) {
                Some(long) => s.coerce(all, long, &Why::Value),
                None => all,
            }
        });
        block(setup, r)
    }
}
