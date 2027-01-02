//! `vars(x)`, `dir(x)`, `getattr(x, name)`, `setattr(x, name, value)` and `hasattr(x, name)`, where the name is a value.
//!
//! The classes have a method for each of them (`open_attrs.rs`). Here is what those do: they compare the name with the
//! names of the attributes that the class has, and give or take the value as a `Json`.

use super::calls::CallArg;
use super::exprs::*;
use super::things::AnyFn;
use super::*;
use crate::attr_hooks::{ANY, GET, HAS, SET, hook};
use crate::open_attrs::{Attrs, MORE};
use wear_ir::Builtin;
use wear_syntax::ast::{CmpOp, Ident};

/// The attributes of a class and of the classes above it.
struct Own {
    fields: Vec<(u32, Name, Ty)>,
    /// Constants of the class, fields that all objects share.
    shared: Vec<Name>,
    properties: Vec<Name>,
    methods: Vec<Name>,
    /// The field with the names that no class declares.
    more: bool,
}

impl<'a> Checker<'a> {
    /// A call in the program.
    pub(super) fn attrs_call(&mut self, what: Attrs, name: &str, args: Vec<CallArg<'a>>, span: Span) -> TExpr {
        let fits = match what {
            Attrs::Vars | Attrs::Dir => args.len() == 1,
            Attrs::Get => (2..=3).contains(&args.len()),
            Attrs::Has => args.len() == 2,
            Attrs::Set => args.len() == 3,
        };
        if !fits || args.iter().any(|a| a.name.is_some()) {
            self.check_only(&args);
            return self.unknown_name(name, span, true);
        }
        let mut out = vec![];
        let mut values = vec![];
        for (i, a) in args.iter().enumerate() {
            let x = self.av(&a.value, (i == 1).then_some(STR));
            let x = self.require_value(x);
            let x = if i == 1 { self.coerce(x, STR, &Why::Value) } else { x };
            if matches!(x.kind, TK::Error) {
                return TExpr::error(span);
            }
            values.push(self.hold(x, &mut out));
        }
        let mut values = values.into_iter();
        let Some(o) = values.next() else { return TExpr::error(span) };
        let ty = self.concrete(o.ty);
        // `getattr(p, name, 0)` and `hasattr(p, name)` for a `p` that may be none
        let asks = what == Attrs::Has || values.len() == 2;
        let (o, there) = match self.t.get(ty) {
            TyK::Optional(t) => (unwrap(o.clone(), t, !asks), asks.then(|| not(is_none(o)))),
            _ => (o, None),
        };
        if self.t.open_var(ty).is_some() && self.put_off(ty, span) {
            return TExpr::error(span);
        }
        if !self.is_json(o.ty) && self.find_method(o.ty, what.method(), None).is_none() {
            let shown = self.show(o.ty);
            self.diag(
                Diag::error(span, format!("`{name}` needs an object of a class of the program, not `{shown}`"), format!("`{name}` butuh objek dari kelas di program ini, bukan `{shown}`"))
                    .help("for other values write the name: `obj.name`", "untuk nilai lain tulis namanya: `obj.nama`"),
            );
            return TExpr::error(span);
        }
        let Some(json) = self.program_json() else {
            self.err(span, format!("`{name}` needs `import json`"), format!("`{name}` butuh `impor json`"));
            return TExpr::error(span);
        };
        let run = |s: &mut Self, a: Attrs, args: Vec<TExpr>| s.method_call_typed(o.clone(), a.method(), args, span);
        let r = match (what, values.next(), values.next()) {
            (Attrs::Get, Some(key), Some(other)) => {
                let other = self.coerce(other, json, &Why::Value);
                let has = run(self, Attrs::Has, vec![key.clone()]);
                let has = there.into_iter().chain([has]).reduce(and).unwrap_or(boolean(false, span));
                let x = run(self, Attrs::Get, vec![key]);
                if matches!(x.kind, TK::Error) {
                    return x;
                }
                TExpr::new(TK::Cond(has.boxed(), x.boxed(), other.boxed()), json, span)
            }
            (Attrs::Set, Some(key), Some(x)) => {
                let x = self.coerce(x, json, &Why::Value);
                run(self, Attrs::Set, vec![key, x])
            }
            (_, key, _) => {
                let x = run(self, what, key.into_iter().collect());
                there.into_iter().chain([x]).reduce(and).unwrap_or(boolean(false, span))
            }
        };
        block(out, r)
    }

    fn own(&mut self, o: &TExpr) -> Own {
        let ty = self.concrete(o.ty);
        let real = |n: &Name| n.chars().all(|c| c.is_alphanumeric() || c == '_');
        let fields = self.fields(ty);
        let more = fields.iter().any(|f| &*f.0 == MORE);
        let fields = fields.into_iter().enumerate().filter(|(_, f)| real(&f.0)).map(|(i, (n, t))| (i as u32, n, t)).collect();
        let mut own = Own { fields, shared: vec![], properties: vec![], methods: vec![], more };
        let &TyK::Nom(d, _) = self.t.kind_ref(ty) else { return own };
        let mut seen: Vec<Name> = own.fields.iter().map(|f| f.1.clone()).collect();
        for c in self.d.ty(d).line.clone() {
            let c = self.d.ty(c);
            if self.is_std_mod(c.module) {
                continue;
            }
            for (n, _) in &c.consts {
                if real(n) && !seen.contains(n) {
                    seen.push(n.clone());
                    own.shared.push(n.clone());
                }
            }
            for f in &c.method_list {
                let f = self.d.func(*f);
                let n = &f.def.name.name;
                // `__eq__` of a named tuple, which the program does not contain.
                let made = n.starts_with("__") && f.def.name.span == c.span;
                if made || !real(n) || seen.contains(n) || Attrs::ALL.iter().any(|a| a.method() == &**n) {
                    continue;
                }
                seen.push(n.clone());
                match f.marks.getter {
                    true => own.properties.push(n.clone()),
                    false => own.methods.push(n.clone()),
                }
            }
        }
        own
    }

    /// The field, and whether it has a value yet if that is not sure.
    fn own_field(&mut self, o: &TExpr, (i, n, t): &(u32, Name, Ty), span: Span) -> (Option<TExpr>, TExpr) {
        let late = self.late_field(o.ty, *i).is_some_and(|f| !self.late_none.contains(&f));
        if let (true, TyK::Optional(inner)) = (late, self.t.get(*t)) {
            let place = TExpr::new(TK::Field(o.clone().boxed(), *i), *t, span);
            return (Some(not(is_none(place.clone()))), unwrap(place, inner, false));
        }
        let x = self.field_of(o.clone(), &Ident { name: n.clone(), span }, span, None);
        (None, self.rvalue(x))
    }

    /// `__getattr__(self, name)` or `__setattr__(self, name, value)` of the class, for a name that only the running
    /// program knows. None: there is no such method, or it cannot work with such a name.
    fn run_hook(&mut self, o: &TExpr, hook: &str, args: Vec<TExpr>, span: Span) -> Option<TExpr> {
        self.find_method(o.ty, hook, Some(args.len()))?;
        let before = self.moment();
        let x = self.method_call_typed(o.clone(), hook, args, span);
        if self.failed_since(&before) {
            self.go_back(&before);
            return None;
        }
        Some(x)
    }

    /// What the methods do. `past`: the attributes themselves, also if the class has a `__setattr__`
    pub(super) fn own_attrs(&mut self, what: Attrs, args: Vec<CallArg<'a>>, past: bool, span: Span) -> TExpr {
        let mut values = vec![];
        for a in &args {
            values.push(self.av(&a.value, None));
        }
        let Some(json) = self.program_json() else {
            self.err(span, "the names of attributes at run time need `import json`", "nama atribut saat program berjalan butuh `impor json`");
            return TExpr::error(span);
        };
        let mut values = values.into_iter();
        let Some(o) = values.next() else { return TExpr::error(span) };
        let own = self.own(&o);
        let kind = {
            let of = self.show(o.ty);
            str_lit(of.split('[').next().unwrap_or(&of), span)
        };
        let st = |x: TExpr| TStmt { kind: TS::Expr(x), span };
        let is = |c: &mut Self, key: &TExpr, n: &Name| c.cmp_typed(CmpOp::Eq, key.clone(), str_lit(n, span), span);
        let more = |s: &mut Self| s.field_of(o.clone(), &Ident { name: MORE.into(), span }, span, None);
        let give = |x: TExpr| TStmt { kind: TS::Return(Some(x)), span };
        match (what, values.next(), values.next()) {
            (Attrs::Vars, ..) => {
                let ty = self.t.dict(STR, json);
                let (first, all) = self.temp("all", TExpr::new(TK::DictLit(vec![]), ty, span));
                let mut out = vec![first];
                for f in &own.fields {
                    let (test, x) = self.own_field(&o, f, span);
                    let x = self.coerce(x, json, &Why::Value);
                    let put = st(self.json_call("__put", vec![all.clone(), str_lit(&f.1, span), x], span));
                    out.push(match test {
                        Some(t) => TStmt { kind: TS::If(t, vec![put], vec![]), span },
                        None => put,
                    });
                }
                if own.more {
                    let more = more(self);
                    out.push(st(self.json_call("__put_all", vec![all.clone(), more], span)));
                }
                block(out, all)
            }
            (Attrs::Dir, ..) => {
                let all = self.method_call_typed(o, Attrs::Vars.method(), vec![], span);
                let names = own.shared.iter().chain(&own.properties).chain(&own.methods).map(|n| str_lit(n, span)).collect();
                let texts = self.t.list(STR);
                self.json_call("__names_of", vec![all, TExpr::new(TK::ListLit(names), texts, span)], span)
            }
            (Attrs::Has, Some(key), _) => {
                let mut any = boolean(false, span);
                for f in &own.fields {
                    let (test, _) = self.own_field(&o, f, span);
                    let here = is(self, &key, &f.1);
                    any = or(any, test.map_or(here.clone(), |t| and(here, t)));
                }
                for n in own.shared.iter().chain(&own.properties).chain(&own.methods) {
                    any = or(any, is(self, &key, n));
                }
                if own.more {
                    let more = more(self);
                    any = or(any, builtin(Builtin::DictHas, vec![more, key], BOOL, span));
                } else if let Some(x) = self.run_hook(&o, &hook(HAS, ANY), vec![key], span) {
                    any = or(any, x);
                }
                any
            }
            (Attrs::Get, Some(key), _) => {
                let mut out = vec![];
                for f in &own.fields {
                    let (test, x) = self.own_field(&o, f, span);
                    let x = self.coerce(x, json, &Why::Value);
                    let here = is(self, &key, &f.1);
                    let here = test.map_or(here.clone(), |t| and(here, t));
                    out.push(TStmt { kind: TS::If(here, vec![give(x)], vec![]), span });
                }
                for n in own.shared.iter().chain(&own.properties) {
                    let x = self.field_of(o.clone(), &Ident { name: n.clone(), span }, span, None);
                    let x = self.rvalue(x);
                    let x = self.coerce(x, json, &Why::Value);
                    out.push(TStmt { kind: TS::If(is(self, &key, n), vec![give(x)], vec![]), span });
                }
                if let TK::Var(v) = o.kind {
                    for n in own.methods.iter().filter(|n| &***n != "__init__") {
                        let before = self.moment();
                        let x = self.any_function(LamSrc::Any(AnyFn::Method(v, n.clone())), span);
                        if self.failed_since(&before) {
                            self.go_back(&before);
                            continue;
                        }
                        out.extend(x.map(|x| TStmt { kind: TS::If(is(self, &key, n), vec![give(x)], vec![]), span }));
                    }
                }
                let last = if own.more {
                    let more = more(self);
                    self.json_call("__more", vec![more, key, kind], span)
                } else if let Some(x) = self.run_hook(&o, GET, vec![key.clone()], span) {
                    self.coerce(x, json, &Why::Value)
                } else {
                    self.json_call("__no_attr", vec![kind, key], span)
                };
                block(out, last)
            }
            (Attrs::Set, Some(key), Some(value)) => {
                if let Some(x) = if past { None } else { self.run_hook(&o, SET, vec![key.clone(), value.clone()], span) } {
                    return x;
                }
                let mut out = vec![];
                let frozen = !past && matches!(self.t.kind_ref(o.ty), &TyK::Nom(d, _) if self.d.ty(d).frozen);
                let names: Vec<Name> = own.fields.iter().map(|f| f.1.clone()).chain(own.properties.iter().cloned()).collect();
                for n in &names {
                    // The value must not be the one that tells the type of the field.
                    if own.fields.iter().any(|f| f.1 == *n && self.t.has_vars(f.2) && self.put_off(f.2, span)) {
                        continue;
                    }
                    let ss = if frozen {
                        vec![st(self.json_call("__is_fixed_attr", vec![kind.clone(), key.clone()], span))]
                    } else {
                        let before = self.moment();
                        let to = self.dest_of(o.clone(), &Ident { name: n.clone(), span }, past, span);
                        let ss = self.store(to, value.clone(), span);
                        if self.failed_since(&before) {
                            self.go_back(&before);
                            vec![st(self.json_call("__no_value_for", vec![kind.clone(), key.clone(), value.clone()], span))]
                        } else {
                            ss
                        }
                    };
                    let ss = ss.into_iter().chain([TStmt { kind: TS::Return(None), span }]).collect();
                    out.push(TStmt { kind: TS::If(is(self, &key, n), ss, vec![]), span });
                }
                let last = if own.more {
                    let more = more(self);
                    self.json_call("__put", vec![more, key, value], span)
                } else {
                    self.json_call("__not_new", vec![kind, key], span)
                };
                block(out, last)
            }
            _ => TExpr::error(span),
        }
    }

    /// `config.host`, where only the running program knows whether there is such a name.
    pub(super) fn more_of(&mut self, args: Vec<CallArg<'a>>, span: Span) -> TExpr {
        let [o, key] = &args[..] else { return TExpr::error(span) };
        let (o, key) = (self.av(&o.value, None), self.av(&key.value, None));
        if self.program_json().is_none() {
            self.err(span, "the names of attributes at run time need `import json`", "nama atribut saat program berjalan butuh `impor json`");
            return TExpr::error(span);
        }
        let shown = self.name_of_type(o.clone(), span);
        let more = self.field_of(o, &Ident { name: MORE.into(), span }, span, None);
        self.json_call("__more", vec![more, key, shown], span)
    }
}
