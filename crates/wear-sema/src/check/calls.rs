//! Calls: matching arguments to parameters, functions, methods, constructors, externs and the
//! functions the compiler handles itself.

use crate::open_attrs::Attrs;
use super::exprs::*;
use super::order::Acts;
use super::spread::{inert, Piece, Shape};
use super::expected::Raised;
use super::*;
use std::borrow::Cow;
use wear_ir::dump::BUILTINS as INTRINSICS;
use wear_ir::{BinOp, Builtin, IntKind};
use wear_syntax::ast::{Expr, ExprKind, Ident, TypeExpr, TypeExprKind};

/// An argument: still source code, or already checked.
#[derive(Clone)]
pub enum Av<'a> {
    E(&'a Expr),
    T(TExpr),
    /// `*xs`: a list whose length nobody knows yet. The flag: nothing else holds the list.
    Rest(TExpr, bool),
    /// The values for a parameter `*args` of the call at this place.
    Pack(Vec<Piece<'a>>, Span),
    /// The value if the test holds, else the default of the parameter. Without a test it is always there, and
    /// comes from the dict of `f(**d)`.
    Maybe(Option<TExpr>, TExpr),
}

#[derive(Clone)]
pub struct CallArg<'a> {
    pub name: Option<&'a Ident>,
    pub value: Av<'a>,
}

/// The argument for every parameter, if there is nothing to find out: the call names no parameter, and neither side has
/// a `*` or `**`.
fn in_order(params: &[ast::Param], args: &[CallArg]) -> Option<Vec<Option<usize>>> {
    let (given, others) = params.split_at_checked(args.len())?;
    let simple = given.iter().chain(others).all(|p| !p.star && !p.named && !p.rest)
        && args.iter().all(|a| a.name.is_none() && !matches!(a.value, Av::Rest(..)))
        && others.iter().all(|p| p.default.is_some());
    simple.then(|| (0..params.len()).map(|i| (i < args.len()).then_some(i)).collect())
}

/// For the values of `*args` and `**options` when a call gives none.
pub(super) const REST_SLOT: u32 = 900;
/// The type of a list or dict that is written as an argument.
const LITERAL_SLOT: u32 = 902;

/// `**d` in a call is an argument with this name.
fn is_named_rest(name: &Ident) -> bool {
    &*name.name == "**"
}

impl CallArg<'_> {
    pub fn is_named_rest(&self) -> bool {
        self.name.is_some_and(is_named_rest)
    }

    pub fn span(&self) -> Span {
        match &self.value {
            Av::E(e) => e.span,
            Av::T(e) | Av::Rest(e, _) | Av::Maybe(_, e) => e.span,
            Av::Pack(_, at) => *at,
        }
    }
}

struct Bound {
    env: Vec<(Name, Ty)>,
    params: Vec<Ty>,
    args: Vec<TExpr>,
    setup: TBlock,
}

/// Text of a called expression for messages.
pub fn callee_name(e: &Expr) -> String {
    match &e.kind {
        ExprKind::Name(n) => n.to_string(),
        ExprKind::Attr { obj, name, .. } => match &obj.kind {
            ExprKind::Name(n) => format!("{n}.{}", name.name),
            _ => name.name.to_string(),
        },
        ExprKind::Index { obj, .. } => callee_name(obj),
        _ => "function".into(),
    }
}

/// Source form of a type annotation.
pub fn show_te(t: &TypeExpr) -> String {
    let all = |ts: &[TypeExpr]| ts.iter().map(show_te).collect::<Vec<_>>().join(", ");
    match &t.kind {
        TypeExprKind::Name { path, args } => {
            let name = match &path[..] {
                [one] => one.name.to_string(),
                _ => path.iter().map(|p| &*p.name).collect::<Vec<_>>().join("."),
            };
            match &*name {
                "__Tuple" => format!("tuple[{}, ...]", all(args)),
                _ if args.is_empty() => name,
                _ => format!("{name}[{}]", all(args)),
            }
        }
        TypeExprKind::Optional(t) => format!("{}?", show_te(t)),
        TypeExprKind::Func { params, ret } => match ret {
            Some(r) => format!("fn({}) -> {}", all(params), show_te(r)),
            None => format!("fn({})", all(params)),
        },
        TypeExprKind::Tuple(ts) => format!("({})", all(ts)),
        TypeExprKind::Weak(t) => format!("weak {}", show_te(t)),
    }
}

/// Makes the text that shows the parameters of a function. Only messages need it.
type Sig<'s, 'a> = &'s dyn Fn(&Checker<'a>) -> String;

/// An expression without a value that does nothing.
pub fn nothing(span: Span) -> TExpr {
    TExpr::new(TK::Print(vec![], false), UNIT, span)
}

/// Functions of the library that take any type, but not none.
const NEED_VALUE: [&str; 30] = [
    "len", "sorted", "sum", "min", "max", "enumerate", "reversed", "zip", "map", "filter", "any", "all", "list", "set", "tuple", "dict", "iter", "next",
    "abs", "round", "divmod", "pow", "ord", "extend", "update", "join", "__map", "__filter", "__zip", "__enumerate",
];

/// Their parameters that may be none all the same: `next(it, default)`, `filter(none, xs)`, `sorted(xs, key=none)`.
fn may_be_none(name: &str, at: usize, param: &str) -> bool {
    matches!(param, "default" | "key") || at == 0 && matches!(name, "filter" | "__filter")
}

impl<'a> Checker<'a> {
    pub fn call(&mut self, e: &'a Expr, callee: &'a Expr, args: &'a [ast::Arg], want: Option<Ty>) -> TExpr {
        if let (ExprKind::Name(n), [first, ..]) = (&callee.kind, args) {
            let truth = match (&**n, &first.value.kind) {
                ("any" | "all", ExprKind::GenExp { elt, .. } | ExprKind::ListComp { elt, .. }) => Some(elt.span),
                ("bool", _) => Some(first.value.span),
                ("filter" | "filterfalse" | "takewhile" | "dropwhile", ExprKind::Lambda { body: ast::LambdaBody::Expr(x), .. }) => Some(x.span),
                _ => None,
            };
            self.truths.extend(truth);
            if matches!(&**n, "sum" | "len" | "sorted" | "list" | "set" | "tuple" | "min" | "max" | "any" | "all" | "enumerate" | "reversed") {
                self.note_looped(&first.value);
            }
        }
        if let ExprKind::Name(n) = &callee.kind {
            let is_test = match self.resolve(n) {
                Res::Entry(en) => matches!(en.builtin, Some(Bi::IsInstance | Bi::HasAttr)) && args.len() == 2 || matches!(en.builtin, Some(Bi::Callable | Bi::IsData)) && args.len() == 1,
                Res::None => self.cxr().env.is_std && matches!(&**n, "__is_js_host" | "__is_js" | "__is_tested" | "__has_method" | "__is_object" | "__is_shared" | "__is_fixed" | "__is_flat" | "__is_parts" | "__is_sendable" | "__holds_any" | "__unpacks_data" | "__is_bound" | "__only_stops" | "__is_class" | "__is_whole" | "__is_function" | "__has_names" | "__has_any" | "__takes_int" | "__can_hash" | "__is_lazy" | "__is_sequence" | "__may_be_data" | "__takes_none" | "__adds_zero" | "__some_have"),
                _ => false,
            };
            if is_test {
                let c = self.cond(e);
                self.cx().flow = c.yes.join(c.no);
                return c.expr;
            }
        }
        let r = if args.iter().any(|a| matches!(a.value.kind, ExprKind::Star(_)) || a.name.as_ref().is_some_and(is_named_rest)) {
            match self.star_args(args) {
                Some((setup, args)) => {
                    let r = match self.function_for_all(callee, &args) {
                        Some(json) => {
                            let f = self.value(callee, Some(json));
                            let f = self.coerce(f, json, &Why::Value);
                            self.run_any(f, args, e.span)
                        }
                        None => self.call_args(e.span, callee, args, want),
                    };
                    block(setup, r)
                }
                None => return TExpr::error(e.span),
            }
        } else {
            let args = args.iter().map(|a| CallArg { name: a.name.as_ref(), value: Av::E(&a.value) }).collect();
            self.call_args(e.span, callee, args, want)
        };
        if *self.t.kind_ref(r.ty) == TyK::Never {
            self.flow().dead = true;
        }
        r
    }

    pub(super) fn av(&mut self, v: &Av<'a>, want: Option<Ty>) -> TExpr {
        match v {
            Av::E(e) => self.expr(e, want),
            Av::T(e) | Av::Maybe(_, e) => e.clone(),
            Av::Pack(items, at) => {
                let want = want.and_then(|w| self.expected(w, |k| if let TyK::List(t) = k { Some(t) } else { None }));
                if items.is_empty() && want.is_none() {
                    // `f()` with `def f(*args)`: the body tells the type of the elements, as for `f([])`.
                    let t = self.open(*at, REST_SLOT);
                    let ty = self.t.list(t);
                    return TExpr::new(TK::ListLit(vec![]), ty, *at);
                }
                self.pack(items.clone(), want, *at)
            }
            Av::Rest(x, _) => {
                self.diag(
                    Diag::error(
                        x.span,
                        "this call needs a fixed number of values, but the length of the list is only known when the program runs",
                        "pemanggilan ini memerlukan jumlah nilai yang tetap, tetapi panjang list baru diketahui saat program berjalan",
                    )
                    .help("pass the elements one by one: `f(xs[0], xs[1])`", "berikan elemennya satu per satu: `f(xs[0], xs[1])`"),
                );
                TExpr::error(x.span)
            }
        }
    }

    /// `Item(**row)`: lists and dicts of the JSON object are copied where the parameter has another type.
    fn named_value(&mut self, v: &Av<'a>, x: TExpr, ty: Option<Ty>) -> TExpr {
        match (v, ty) {
            (Av::Maybe(..), Some(t)) if self.is_json(x.ty) => self.json_copy(x, t).unwrap_or_else(|x| x),
            _ => x,
        }
    }

    /// `sorted(xs, key=key)` where `key` is a value of any kind: the library looks for the none of an optional type.
    fn key_or_none(&mut self, x: TExpr) -> TExpr {
        let span = x.span;
        let inner = if let &TyK::Optional(t) = self.t.kind_ref(x.ty) { Some(t) } else { None };
        if !self.is_json(inner.unwrap_or(x.ty)) {
            return x;
        }
        let to = if inner.is_some() { x.ty } else { self.t.optional(x.ty) };
        let (first, x) = self.temp("j", x);
        let j = inner.map_or(x.clone(), |t| unwrap(x.clone(), t, false));
        let null = self.method_call_typed(j.clone(), "is_null", vec![], span);
        let null = if inner.is_some() { or(is_none(x), null) } else { null };
        let [none, some] = [TK::None, TK::Some(j.boxed())].map(|k| TExpr::new(k, to, span));
        block(vec![first], TExpr::new(TK::Cond(null.boxed(), none.boxed(), some.boxed()), to, span))
    }

    /// The value of an argument; where a list was too short for it, the default counts.
    /// `ty` is the type of the parameter, fixed here if it was unknown.
    pub(super) fn or_default(&mut self, v: &Av<'a>, x: TExpr, ty: &mut Option<Ty>, why: &Why, default: impl FnOnce(&mut Self, Option<Ty>) -> TExpr) -> TExpr {
        let Av::Maybe(Some(test), _) = v else { return x };
        let span = x.span;
        if self.t.has_error(x.ty) {
            return x;
        }
        let d = default(self, ty.or(Some(x.ty)));
        let t = match *ty {
            Some(t) => t,
            None => {
                let t = self.join_types(x.ty, d.ty).unwrap_or(d.ty);
                self.settle(t)
            }
        };
        *ty = Some(t);
        let d = self.coerce(d, t, why);
        match self.try_coerce(x, t) {
            Ok(x) => TExpr::new(TK::Cond(test.clone().boxed(), x.boxed(), d.boxed()), t, span),
            Err(x) => {
                // All values of the list or dict have one type, which this parameter cannot take: there may be none for it.
                let Why::Arg { func, param } = why else { return TExpr::error(span) };
                let text = format!("{func}() argument '{param}' must be {}, not {}", self.show(t), self.show(x.ty));
                let stop = self.prelude_call("__wrong_argument", vec![str_lit(&text, span)], span);
                let stop = TStmt { kind: TS::If(test.clone(), vec![TStmt { kind: TS::Expr(stop), span }], vec![]), span };
                block(vec![stop], d)
            }
        }
    }

    /// Checks arguments of a call that failed, to report mistakes inside them too.
    pub(super) fn check_only(&mut self, args: &[CallArg<'a>]) {
        for a in args {
            if let Av::E(e) = a.value {
                // A lambda without a known target would only produce a second error.
                if !matches!(e.kind, ExprKind::Lambda { .. }) {
                    self.expr(e, None);
                }
            }
        }
    }

    pub fn call_args(&mut self, span: Span, callee: &'a Expr, mut args: Vec<CallArg<'a>>, want: Option<Ty>) -> TExpr {
        if let Some(x) = self.type_of(callee).filter(|_| !self.cxr().env.is_std) {
            args = match self.make_alike(x, args, span) {
                Ok(x) => return x,
                Err(args) => args,
            };
        }
        match &callee.kind {
            ExprKind::Name(n) => match self.resolve(n) {
                Res::Var(v) => {
                    let ty = self.var_ty(v);
                    if self.is_called(ty) {
                        let f = self.read_var(v, callee.span, false);
                        if let Some(def) = self.cxr().vars[v.ix()].def {
                            return self.call_local(f, v, def, args, span);
                        }
                        return self.call_value(f, n, args, span);
                    }
                    // A variable and a function may share a name.
                    match self.d.lookup(self.cxr().env.module, n).filter(|e| e.is_callable()).map(Cow::into_owned) {
                        Some(en) => self.call_entry(&en, n, &[], args, want, span, callee.span),
                        None => {
                            let f = self.read_var(v, callee.span, false);
                            self.call_value(f, n, args, span)
                        }
                    }
                }
                Res::Later(_) => match self.d.lookup(self.cxr().env.module, n).filter(|e| e.is_callable()).map(Cow::into_owned) {
                    Some(en) => self.call_entry(&en, n, &[], args, want, span, callee.span),
                    None => {
                        self.check_only(&args);
                        self.expr(callee, None)
                    }
                },
                Res::Fn(f) => self.call_fns(&[f], None, &[], args, want, span),
                Res::Entry(en) => {
                    if let Some(g) = en.var {
                        let ty = self.globals[g.ix()].ty;
                        if self.is_called(ty) || !(en.is_callable() || en.alias.is_some()) {
                            let f = self.read_global(g, callee.span, false);
                            return self.call_value(f, n, args, span);
                        }
                    }
                    if let Some(x) = self.refused_by_library(&en, n, &args, span) {
                        return x;
                    }
                    self.call_entry(&en, n, &[], args, want, span, callee.span)
                }
                Res::None => {
                    if self.cxr().env.is_std && n.starts_with("__") {
                        return self.intrinsic(n, args, span, callee.span);
                    }
                    if &**n == "super" {
                        self.err(callee.span, "`super()` must be followed by `.method(...)`", "`super()` harus diikuti `.metode(...)`");
                        return TExpr::error(span);
                    }
                    if let Some((ty, v)) = self.variant_by_name(n, want, callee.span) {
                        return self.construct_variant(ty, v, args, span);
                    }
                    if &**n == "issubclass" {
                        if let Some(x) = self.is_subclass_call(&args, span) {
                            return x;
                        }
                    }
                    self.check_only(&args);
                    self.unknown_name(n, callee.span, true)
                }
            },
            ExprKind::Attr { obj, name, optional } => {
                if let Some(base) = self.super_base(obj) {
                    return self.super_call(base, name, args, want, span);
                }
                if let Some(x) = self.type_of(obj).filter(|_| !optional && !self.cxr().env.is_std) {
                    args = match self.call_of_type(x, name, args, want, span) {
                        Ok(x) => return x,
                        Err(args) => args,
                    };
                }
                if !optional {
                    if let Some(x) = self.basic_type_call(obj, name, &mut args, want, span) {
                        return x;
                    }
                    if let Some(x) = self.cache_call(obj, &name.name, &args, span) {
                        return x;
                    }
                    if &*name.name == "__wrapped__" {
                        if let Some(x) = self.wrapped_call(obj, &mut args, want, span) {
                            return x;
                        }
                    }
                    if let Some(f) = self.function_of_function(obj, name) {
                        return self.call_fns(&[f], None, &[], args, want, span);
                    }
                    if let Some(en) = self.static_entry(obj) {
                        if let Some(m) = en.module {
                            return match self.d.scopes[m.0 as usize].get(&name.name).cloned() {
                                Some(en) => match en.var {
                                    Some(g) if !en.is_callable() || self.is_called(self.globals[g.ix()].ty) => {
                                        let f = self.read_global(g, callee.span, false);
                                        self.call_value(f, &name.name, args, span)
                                    }
                                    _ => self.call_entry(&en, &name.name, &[], args, want, span, name.span),
                                },
                                None => {
                                    self.check_only(&args);
                                    self.no_member(m, name)
                                }
                            };
                        }
                        if let Some(d) = en.ty {
                            // `Order.Line("cup")` with a class in the body of `Order`
                            return match en.member(&self.d, &name.name) {
                                Some(inner) => self.call_entry(&inner, &name.name, &[], args, want, span, name.span),
                                None => self.type_call(callee, d, name, args, want, span),
                            };
                        }
                        if let Some(a) = en.alias {
                            let (te, module) = (self.d.aliases[a.ix()].ty, self.d.aliases[a.ix()].module);
                            let t = self.lower_type_in(te, module, &[]);
                            if let &TyK::Nom(d, _) = self.t.kind_ref(t) {
                                return self.type_call(callee, d, name, args, want, span);
                            }
                        }
                    }
                }
                if let Some(inner) = self.inner_of_self(obj, name) {
                    return self.call_entry(&inner, &name.name, &[], args, want, span, name.span);
                }
                if let (ExprKind::Str(s), "format") = (&obj.kind, &*name.name) {
                    return self.str_format(s, args, obj.span, span);
                }
                let on_self = matches!(&obj.kind, ExprKind::Name(n) if &**n == "self");
                let struct_init = on_self && self.cxr().init.as_ref().is_some_and(|i| i.struct_fields.is_some());
                if on_self && !struct_init && self.is_own_method(&name.name) {
                    let me = self.this_in_init(obj.span);
                    let gives = self.self_call(None, &name.name, obj.span);
                    let r = self.method_call(me, &name.name, name.span, args, want, span);
                    self.flow().fields.extend(gives);
                    return r;
                }
                let o = self.value(obj, None);
                let o = if &*name.name == "isdisjoint" { self.views(obj, o, obj, TExpr::error(span), Some(ast::CmpOp::In)).0 } else { o };
                let o = if &*name.name == "format" && !*optional { self.as_format(o) } else { o };
                if &*name.name == "format" && self.kind(o.ty) == TyK::Str {
                    if let TK::Str(s) = &o.kind {
                        return self.str_format(&s.clone(), args, obj.span, span);
                    }
                    return match self.constant_text(obj, &o) {
                        Some(text) => self.str_format(&text, args, obj.span, span),
                        None => self.format_later(o, args, span),
                    };
                }
                if *optional {
                    return self.optional_chain(o, span, |s, o| s.method_call(o, &name.name, name.span, args, want, span));
                }
                if struct_init {
                    return self.struct_init_call(o, name, args, want, span);
                }
                self.method_call(o, &name.name, name.span, args, want, span)
            }
            ExprKind::Index { obj, index } => {
                let entry = match &obj.kind {
                    ExprKind::Name(n) => match self.resolve(n) {
                        Res::Entry(en) if en.var.is_none() => Some(en),
                        Res::Fn(f) => Some(Entry { funcs: Funcs::One(f), ..Entry::default() }),
                        _ => None,
                    },
                    _ => self.static_entry(obj),
                };
                let generic = entry.as_ref().is_some_and(|en| en.is_callable() || en.alias.is_some());
                if generic || (self.names_type(obj) && !self.any_var(obj)) {
                    let ts: Vec<&'a Expr> = match &index.kind {
                        ExprKind::Tuple(xs) if xs.first().is_none_or(|x| x.span.lo == index.span.lo) => xs.iter().collect(),
                        _ => vec![index],
                    };
                    let mut targs = vec![];
                    for t in ts {
                        match self.expr_type(t) {
                            Some(t) => targs.push(t),
                            None => {
                                self.err(t.span, "this is not a type", "ini bukan sebuah tipe");
                                return TExpr::error(span);
                            }
                        }
                    }
                    let name = callee_name(obj);
                    // `list[int]()`, `dict[str, int]()`
                    if entry.as_ref().is_none_or(|en| en.ty.is_none() && en.alias.is_none())
                        && matches!(&*name, "list" | "dict" | "set" | "daftar" | "kamus" | "himpunan")
                    {
                        if let Some(ty) = self.expr_type(callee) {
                            if args.is_empty() {
                                return self.empty_container(ty, span);
                            }
                            let en = entry.unwrap_or_default();
                            let r = self.call_entry(&en, &name, &[], args, Some(ty), span, callee.span);
                            return self.coerce(r, ty, &Why::Value);
                        }
                        return TExpr::error(span);
                    }
                    let en = entry.unwrap_or_default();
                    return self.call_entry(&en, &name, &targs, args, want, span, callee.span);
                }
                let f = self.value(callee, None);
                self.call_value(f, &callee_name(callee), args, span)
            }
            _ => {
                if self.type_of(callee).is_some() {
                    self.check_only(&args);
                    self.diag(
                        Diag::error(
                            callee.span,
                            "the type of an object cannot be called: which class it is would be known only when the program runs",
                            "tipe sebuah objek tidak bisa dipanggil: kelasnya baru diketahui saat program berjalan",
                        )
                        .help(
                            "write the name of the class, or give the class a method that creates the object",
                            "tulis nama kelasnya, atau beri kelas itu metode yang membuat objeknya",
                        ),
                    );
                    return TExpr::error(span);
                }
                let f = self.value(callee, None);
                self.call_value(f, &callee_name(callee), args, span)
            }
        }
    }

    /// The definition behind a function or a method of the program, and the object if it is the method of one.
    pub(super) fn known_def(&mut self, obj: &'a Expr) -> Option<(&'a ast::FuncDef, Option<FnId>, Option<TExpr>)> {
        let by_id = |s: &Self, f: FnId| (s.d.func(f).def, Some(f), None);
        if let ExprKind::Name(n) = &obj.kind {
            return match self.resolve(n) {
                Res::Fn(f) => Some(by_id(self, f)),
                Res::Var(v) => self.cxr().vars[v.ix()].def.map(|d| (d, None, None)),
                Res::Entry(en) if en.var.is_none() => en.funcs.first().map(|f| by_id(self, *f)),
                _ => None,
            };
        }
        if let Some(f) = self.static_entry(obj).and_then(|en| en.funcs.first().copied()) {
            return Some(by_id(self, f));
        }
        let ExprKind::Attr { obj, name, optional: false } = &obj.kind else { return None };
        if let Some(d) = self.static_entry(obj).and_then(|en| en.ty) {
            return self.d.find_method(d, &name.name).map(|(_, fs)| by_id(self, fs[0]));
        }
        if self.static_entry(obj).is_some() {
            return None;
        }
        let o = self.value(obj, None);
        let ty = self.concrete(o.ty);
        let f = self.find_method(ty, &name.name, None)?.0;
        Some((self.d.func(f).def, Some(f), Some(o)))
    }

    /// `fib.cache_info()`, `Grid.best.cache_clear()`
    fn cache_call(&mut self, obj: &'a Expr, name: &str, args: &[CallArg<'a>], span: Span) -> Option<TExpr> {
        let method = match name {
            "cache_info" => "info",
            "cache_clear" => "clear",
            "cache_parameters" => "parameters",
            _ => return None,
        };
        if !args.is_empty() {
            return None;
        }
        let (def, f, o) = self.known_def(obj)?;
        let caches = crate::decorate::caches_name(&def.name);
        let caches = match f {
            Some(f) => {
                let g = self.d.scopes[self.d.func(f).module.0 as usize].get(&*caches)?.var?;
                self.read_global(g, span, false)
            }
            None => match self.resolve(&caches) {
                Res::Var(v) => self.read_var(v, span, false),
                _ => return None,
            },
        };
        let x = self.method_call_typed(caches, method, vec![], span);
        Some(match o.filter(|o| !is_pure(o)) {
            Some(o) => block(vec![TStmt { kind: TS::Expr(o), span }], x),
            None => x,
        })
    }

    /// The function that `@cache` stands in front of.
    pub(super) fn wrapped(&mut self, obj: &'a Expr) -> Option<(FnId, Option<TExpr>)> {
        let (_, f, o) = self.known_def(obj)?;
        let decl = self.d.func(f?);
        if !decl.marks.cache || decl.is_std {
            return None;
        }
        let raw = match decl.owner {
            FnOwner::Type(d) => {
                let own = format!("{}@", decl.name());
                let at = decl.def.name.span.lo.to_string();
                self.d.ty(d).methods.iter().find(|(n, _)| n.starts_with(&own) && n.ends_with(&at)).map(|(_, fs)| fs[0])
            }
            _ => self.d.scopes[decl.module.0 as usize].get(&*format!("{}.raw", decl.name())).and_then(|e| e.funcs.first().copied()),
        };
        raw.map(|f| (f, o))
    }

    fn wrapped_call(&mut self, obj: &'a Expr, args: &mut Vec<CallArg<'a>>, want: Option<Ty>, span: Span) -> Option<TExpr> {
        let (f, _) = self.wrapped(obj)?;
        let args = std::mem::take(args);
        if !self.d.func(f).has_self() {
            return Some(self.call_fns(&[f], None, &[], args, want, span));
        }
        let name = self.d.func(f).name().clone();
        let mut args = args.into_iter();
        // Like Python, a method takes the object as the first argument here.
        let Some(me) = args.next() else {
            self.err(span, "the object is missing: `__wrapped__(obj, ...)`", "objeknya tidak ada: `__wrapped__(obj, ...)`");
            return Some(TExpr::error(span));
        };
        let me = self.av(&me.value, None);
        Some(self.method_call(me, &name, span, args.collect(), want, span))
    }

    /// `chain.from_iterable` is the function `_chain_from_iterable` of the library.
    fn function_of_function(&self, obj: &'a Expr, name: &Ident) -> Option<FnId> {
        let en = match &obj.kind {
            ExprKind::Name(n) => match self.resolve(n) {
                Res::Entry(en) if en.var.is_none() => en,
                _ => return None,
            },
            _ => self.static_entry(obj)?,
        };
        let decl = self.d.func(*en.funcs.first()?);
        let own = format!("_{}_{}", decl.name(), name.name);
        let scope = &self.d.scopes[decl.module.0 as usize];
        decl.is_std.then(|| scope.get(&*own).and_then(|e| e.funcs.first().copied()))?
    }

    fn any_var(&self, e: &Expr) -> bool {
        matches!(&e.kind, ExprKind::Name(n) if matches!(self.resolve(n), Res::Var(_) | Res::Later(_)))
    }

    pub fn empty_container(&mut self, ty: Ty, span: Span) -> TExpr {
        let kind = match self.t.get(ty) {
            TyK::List(_) => TK::ListLit(vec![]),
            TyK::Set(_) => TK::SetLit(vec![]),
            TyK::Dict(..) => TK::DictLit(vec![]),
            _ => return TExpr::error(span),
        };
        TExpr::new(kind, ty, span)
    }

    /// `f` in `def run(f): return f(1)` is the variable, also if the module has a function `f`. A `Json` may hold one.
    fn is_called(&mut self, ty: Ty) -> bool {
        self.is_json(ty) || self.is_callable(ty)
    }

    pub fn is_callable(&mut self, ty: Ty) -> bool {
        match self.t.get(ty) {
            TyK::Func(..) => true,
            TyK::Optional(t) => matches!(self.t.kind_ref(t), TyK::Func(..)),
            TyK::Nom(..) => self.find_method(ty, "__call__", None).is_some() || self.each_below_has(ty, "__call__"),
            TyK::Var(_) => self.t.open_var(ty).is_some(),
            _ => false,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn call_entry(
        &mut self,
        en: &Entry,
        name: &str,
        targs: &[Ty],
        args: Vec<CallArg<'a>>,
        want: Option<Ty>,
        span: Span,
        at: Span,
    ) -> TExpr {
        if !en.funcs.is_empty() {
            if args.is_empty() && en.funcs.iter().all(|f| self.d.func(*f).is_std) {
                // `list()`, `dict()`, `set()`: like the empty literals.
                let ty = match name {
                    "list" | "daftar" => Some(self.fresh_container(TyK::List(ERROR), span)),
                    "set" | "himpunan" => Some(self.fresh_container(TyK::Set(ERROR), span)),
                    "dict" | "kamus" => Some(self.fresh_container(TyK::Dict(ERROR, ERROR), span)),
                    _ => None,
                };
                if let Some(ty) = ty {
                    if let Some(w) = want {
                        self.hint(ty, w);
                    }
                    return self.empty_container(ty, span);
                }
            }
            return self.call_fns(&en.funcs.clone(), None, targs, args, want, span);
        }
        if let Some(d) = en.ty {
            let ty = if targs.is_empty() {
                self.open_type(d, want, span)
            } else {
                let n = self.d.ty(d).generics.len();
                if n != targs.len() {
                    self.err(
                        at,
                        format!("`{name}` takes {n} type argument{}, found {}", if n == 1 { "" } else { "s" }, targs.len()),
                        format!("`{name}` memerlukan {n} argumen tipe, ditemukan {}", targs.len()),
                    );
                    return TExpr::error(span);
                }
                self.t.mk(TyK::Nom(d, targs.into()))
            };
            return self.construct(ty, args, want, span, at);
        }
        if let Some(a) = en.alias {
            let al = &self.d.aliases[a.ix()];
            let (generics, te, module) = (al.generics.clone(), al.ty, al.module);
            let env: Vec<(Name, Ty)> =
                generics.into_iter().enumerate().map(|(i, g)| (g, targs.get(i).copied().unwrap_or_else(|| self.open(span, i as u32)))).collect();
            let ty = self.lower_type_in(te, module, &env);
            return match self.t.get(ty) {
                TyK::Nom(..) => self.construct(ty, args, want, span, at),
                TyK::List(_) | TyK::Dict(..) | TyK::Set(_) if args.is_empty() => self.empty_container(ty, span),
                TyK::Error => TExpr::error(span),
                // `UserId(7)` where `UserId = int`
                _ if super::exprs::is_basic_type(&self.t.show(ty)) => {
                    let n = self.t.show(ty);
                    let en = self.d.lookup(crate::modules::PRELUDE, &n).unwrap_or_default().into_owned();
                    self.call_entry(&en, &n, &[], args, want, span, at)
                }
                TyK::List(_) | TyK::Dict(..) | TyK::Set(_) => {
                    // The elements are converted to the type of the alias.
                    let n = match self.t.get(ty) {
                        TyK::List(_) => "list",
                        TyK::Set(_) => "set",
                        _ => "dict",
                    };
                    let en = self.d.lookup(crate::modules::PRELUDE, n).unwrap_or_default().into_owned();
                    let x = self.call_entry(&en, n, &[], args, Some(ty), span, at);
                    self.coerce(x, ty, &Why::Value)
                }
                _ => {
                    self.err(at, format!("the type `{name}` cannot be called"), format!("tipe `{name}` tidak bisa dipanggil"));
                    TExpr::error(span)
                }
            };
        }
        if let Some(x) = en.ext {
            return self.call_extern(x, args, span);
        }
        if let Some(b) = en.builtin {
            return self.call_builtin(b, name, args, want, span);
        }
        self.check_only(&args);
        self.err(at, format!("`{name}` is a module, not a function"), format!("`{name}` adalah modul, bukan fungsi"));
        TExpr::error(span)
    }

    fn fresh_container(&mut self, k: TyK, span: Span) -> Ty {
        let v = self.open(span, 0);
        match k {
            TyK::List(_) => self.t.list(v),
            TyK::Set(_) => self.t.set(v),
            _ => {
                let w = self.open(span, 1);
                self.t.dict(v, w)
            }
        }
    }

    // ------------------------------------------------------ plain functions

    /// `asyncio.run(main())` as a statement: on a web page, which cannot wait, this only starts `main`.
    fn without_result(&self, f: FnId, span: Span) -> FnId {
        let decl = self.d.func(f);
        if self.cxr().alone != Some(span) || self.cxr().env.is_std || &**decl.name() != "run" {
            return f;
        }
        let other = self.d.scopes[decl.module.0 as usize].get("__run_only");
        other.and_then(|e| e.funcs.first().copied()).unwrap_or(f)
    }

    pub(super) fn call_fns(
        &mut self,
        fs: &[FnId],
        owner: Option<Ty>,
        targs: &[Ty],
        args: Vec<CallArg<'a>>,
        want: Option<Ty>,
        span: Span,
    ) -> TExpr {
        let mut args = args;
        if owner.is_none() && args.len() == 2 && self.d.func(fs[0]).is_std && &**self.d.func(fs[0]).name() == "map" {
            if let Some(r) = self.map_mixed(&mut args, span) {
                return r;
            }
        }
        if Self::arg_count(&args).is_none() && owner.is_none() && self.d.func(fs[0]).is_std {
            match &**self.d.func(fs[0]).name() {
                "zip" => return self.zip_star(args, span),
                // `max(*xs)` is `max(xs)`.
                "min" | "max" => {
                    let (plain, named): (Vec<_>, Vec<_>) = args.into_iter().partition(|a| a.name.is_none());
                    let xs = self.pack(Self::arg_pieces(plain), None, span);
                    if matches!(xs.kind, TK::Error) {
                        return xs;
                    }
                    args = vec![CallArg { name: None, value: Av::T(xs) }];
                    args.extend(named);
                }
                _ => {}
            }
        }
        let mut f = self.pick_for(fs, &args);
        if owner.is_none() && self.d.func(f).is_std {
            f = self.without_result(f, span);
            f = self.for_literal_size(f, &mut args);
        }
        if owner.is_none() {
            self.lazy_args(f, &mut args);
            f = self.own_iterator(f, &args);
        }
        let decl = self.d.func(f);
        // `pow(2, -1)` is `2 ** -1`: a negative literal gives a float.
        if decl.module == crate::modules::PRELUDE && &**decl.name() == "pow" && args.len() == 2 && args.iter().all(|a| a.name.is_none()) {
            let [x, y] = [0, 1].map(|i| self.av(&args[i].value, None));
            let (x, y) = (self.require_value(x), self.require_value(y));
            return self.binary(ast::BinOp::Pow, x, y, span);
        }
        if decl.module == crate::modules::PRELUDE && owner.is_none() && &**decl.name() == "dict" && args.iter().any(|a| a.name.is_some()) {
            let mut args = self.named_as_dict(args, span);
            let Some(Av::T(named)) = args.pop().map(|a| a.value) else { return TExpr::error(span) };
            if args.is_empty() {
                return named;
            }
            let first = self.call_fns(fs, None, targs, args, want, span);
            return self.binary(ast::BinOp::BitOr, first, named, span);
        }
        let copies_dict = decl.module == crate::modules::PRELUDE && owner.is_none() && &**decl.name() == "dict" && args.len() == 1;
        if copies_dict && self.holds_any_keys() {
            let before = self.moment();
            let x = self.av(&args[0].value, None);
            if let Some(d) = self.copied_any_dict(&x) {
                return d;
            }
            self.go_back(&before);
        }
        let decl = self.d.func(f);
        // `list(x for x in xs)` is a list comprehension.
        if decl.module == crate::modules::PRELUDE && owner.is_none() && &**decl.name() == "list" {
            if let [CallArg { name: None, value: Av::E(Expr { kind: ExprKind::GenExp { elt, clauses }, span }) }] = &args[..] {
                let want = want.and_then(|w| self.expected(w, |k| if let TyK::List(t) = k { Some(t) } else { None }));
                return self.list_comp(elt, clauses, want, *span);
            }
        }
        // `max(a, b, c)` is `max(max(a, b), c)`.
        if decl.is_std && owner.is_none() && matches!(&**decl.name(), "min" | "max") {
            if args.len() > 1 && !self.cxr().env.is_std {
                // `max(counts["a"], 0.5)` does not turn the counts into floats.
                for a in args.iter_mut().filter(|a| a.name.is_none()) {
                    let x = self.av(&a.value, None);
                    a.value = Av::T(self.only_read(x));
                }
            }
            let named = args.iter().filter(|a| a.name.is_some()).cloned().collect::<Vec<_>>();
            let mut plain = args.iter().filter(|a| a.name.is_none()).cloned();
            if args.len() - named.len() > 2 {
                let mut acc = plain.next();
                for x in plain {
                    let Some(a) = acc else { break };
                    let mut pair = vec![a, x];
                    pair.extend(named.iter().cloned());
                    let r = self.call_fn(f, None, None, &[], pair, None, span);
                    acc = Some(CallArg { name: None, value: Av::T(r) });
                }
                return match acc.map(|a| a.value) {
                    Some(Av::T(r)) => r,
                    _ => TExpr::error(span),
                };
            }
        }
        self.call_fn(f, owner, None, targs, args, want, span)
    }

    /// `combinations(xs, 2)` is `_combinations_2(xs)`, which gives pairs: the type of a tuple contains its
    /// length. Without such a function, or if the size is not a literal, nothing changes.
    fn for_literal_size(&self, f: FnId, args: &mut Vec<CallArg<'a>>) -> FnId {
        let decl = self.d.func(f);
        let size = match &**decl.name() {
            "combinations" | "permutations" | "combinations_with_replacement" => "r",
            "product" => "repeat",
            _ => return f,
        };
        let at = args.iter().position(|a| match a.name {
            Some(n) => &*n.name == size,
            None => false,
        });
        let at = at.or((size == "r" && args.len() == 2).then_some(1));
        let (Some(at), 2) = (at, args.len()) else { return f };
        let Av::E(Expr { kind: ExprKind::Int(n), .. }) = args[at].value else { return f };
        let name = format!("_{}_{n}", decl.name());
        let Some(own) = self.d.scopes[decl.module.0 as usize].get(&*name).and_then(|e| e.funcs.first().copied()) else { return f };
        args.remove(at);
        own
    }

    /// Parameters of a function as they were written.
    fn signature(&self, f: FnId) -> String {
        let d = self.d.func(f);
        let owner = match d.owner {
            FnOwner::Type(t) => format!("{}.", self.d.ty(t).name),
            _ => String::new(),
        };
        self.signature_of(&format!("{owner}{}", d.name()), d.params(), d.def.ret.as_ref())
    }

    fn signature_of(&self, name: &str, params: &[ast::Param], ret: Option<&TypeExpr>) -> String {
        let mut ps: Vec<String> = vec![];
        let mut star = false;
        for p in params {
            let mut s = p.name.name.to_string();
            let mut ty = p.ty.as_ref();
            if p.star {
                s.insert(0, '*');
                // `*args: int` is kept as `list[int]`.
                ty = match ty.map(|t| &t.kind) {
                    Some(TypeExprKind::Name { args, .. }) => args.first(),
                    _ => None,
                };
            } else if p.rest {
                s.insert_str(0, "**");
                ty = match ty.map(|t| &t.kind) {
                    Some(TypeExprKind::Name { args, .. }) => args.last(),
                    _ => None,
                };
            } else if p.named && !star {
                ps.push("*".into());
            }
            star |= p.star || p.named;
            if let Some(t) = ty {
                s.push_str(&format!(": {}", show_te(t)));
            }
            if p.default.is_some() && !p.rest {
                s.push_str(" = ...");
            }
            ps.push(s);
        }
        match ret {
            Some(r) => format!("{name}({}) -> {}", ps.join(", "), show_te(r)),
            None => format!("{name}({})", ps.join(", ")),
        }
    }

    /// Finds the argument for every parameter (`None`: use the default). Statements that must run
    /// first are added to `setup`. `defaults`: a list passed with `*` may leave parameters empty.
    #[allow(clippy::too_many_arguments)]
    fn match_args(
        &mut self,
        name: &str,
        params: &[Shape<'a>],
        args: &mut Vec<CallArg<'a>>,
        setup: &mut TBlock,
        defaults: bool,
        span: Span,
        sig: Sig<'_, 'a>,
        def: Option<Span>,
    ) -> Option<Vec<Option<usize>>> {
        // `def f(*args, **options)` inside a function: the parser may have dropped the second one.
        self.wants_names |= self.loaded.drops_names
            && params.iter().any(|p| p.star)
            && !params.iter().any(|p| p.rest)
            && args.iter().any(|a| a.is_named_rest() || a.name.is_some_and(|n| !params.iter().any(|p| p.name == n.name)));
        let own = |a: &CallArg| a.is_named_rest() || a.name.is_some_and(|n| params.iter().any(|p| p.rest && p.name == n.name));
        let given = args.iter().filter(|a| !own(a)).count();
        if args.iter().any(CallArg::is_named_rest) {
            *args = self.spread_names(name, params, std::mem::take(args), setup, span)?;
        }
        let (ss, all) = self.spread(name, params, std::mem::take(args), defaults, span)?;
        *args = all;
        setup.extend(ss);
        let slots = self.assign_args(name, params, args, given, span, sig, def);
        if slots.is_none() {
            self.check_only(args);
        }
        slots
    }

    /// A library function whose last parameter is `__named: dict[str, T]` takes any `name=value`:
    /// those of other names become that dict.
    fn pack_named(&mut self, params: &'a [ast::Param], m: ModId, env: &[(Name, Ty)], args: &mut Vec<CallArg<'a>>, span: Span) {
        let Some(last) = params.last().filter(|p| &*p.name.name == "__named") else { return };
        let Some(ty) = last.ty.as_ref().map(|t| self.lower_type_in(t, m, env)) else { return };
        let &TyK::Dict(_, item) = self.t.kind_ref(ty) else { return };
        let fixed = |a: &CallArg| a.name.is_none_or(|n| params.iter().any(|p| p.name.name == n.name));
        let (known, extra): (Vec<_>, Vec<_>) = std::mem::take(args).into_iter().partition(fixed);
        *args = known;
        let mut items: Vec<(TExpr, TExpr)> = vec![];
        for a in &extra {
            let Some(n) = a.name else { continue };
            let x = self.av(&a.value, Some(item));
            let x = self.coerce(x, item, &Why::Value);
            items.push((TExpr::new(TK::Str(n.name.into()), STR, n.span), x));
        }
        if !items.is_empty() {
            args.push(CallArg { name: Some(&last.name), value: Av::T(TExpr::new(TK::DictLit(items), ty, span)) });
        }
    }

    /// `def f(a, **options)`: the arguments with other names, and what `**d` has besides, become the dict `options`.
    /// `ty`: its type, if known.
    fn pack_options(&mut self, params: &'a [ast::Param], ty: Option<Ty>, args: &mut Vec<CallArg<'a>>, setup: &mut TBlock, span: Span) {
        let Some((last, others)) = params.split_last().filter(|p| p.0.rest) else { return };
        let extra = |a: &CallArg| !a.is_named_rest() && a.name.is_some_and(|n| others.iter().all(|p| p.name.name != n.name));
        self.in_turn(args, &extra, setup);
        let mut parts: Vec<TExpr> = vec![];
        let mut run = vec![];
        let mut place = None;
        let all = std::mem::take(args);
        let count = all.len();
        for (i, a) in all.into_iter().enumerate() {
            let is_extra = extra(&a);
            let rest = if let (true, Av::T(d)) = (a.is_named_rest(), &a.value) { Some(d.clone()) } else { None };
            if is_extra {
                place = Some(args.len());
                run.push(a);
            } else {
                args.push(a);
            }
            if (rest.is_some() || i + 1 == count) && !run.is_empty() {
                parts.extend(self.options_of(last, ty, std::mem::take(&mut run), span));
            }
            if let Some(d) = rest {
                let names = others.iter().filter(|p| !p.star).map(|p| str_lit(&p.name.name, span)).collect();
                let texts = self.t.list(STR);
                parts.push(self.prelude_call("__other_names", vec![d, TExpr::new(TK::ListLit(names), texts, span)], span));
            }
        }
        if parts.is_empty() {
            let ty = ty.unwrap_or_else(|| {
                let v = self.open(span, REST_SLOT);
                self.t.dict(STR, v)
            });
            parts.push(TExpr::new(TK::DictLit(vec![]), ty, span));
        }
        // The entries have the order of the call: `f(a=1, **d, b=2)`
        let all = parts.into_iter().reduce(|a, b| self.binary(ast::BinOp::BitOr, a, b, span));
        let arg = all.map(|d| CallArg { name: Some(&last.name), value: Av::T(d) });
        let at = place.unwrap_or(args.len());
        args.splice(at..at, arg);
    }

    /// The dict that arguments with names of their own become.
    fn options_of(&mut self, param: &'a ast::Param, ty: Option<Ty>, extra: Vec<CallArg<'a>>, span: Span) -> Option<TExpr> {
        let Some((ty, TyK::Dict(_, item))) = ty.map(|t| (t, self.t.get(t))) else {
            return self.named_as_dict(extra, span).pop().and_then(|a| if let Av::T(d) = a.value { Some(d) } else { None });
        };
        let mut items = vec![];
        for a in &extra {
            let Some(n) = a.name else { continue };
            let x = self.av(&a.value, Some(item));
            let x = self.coerce(x, item, &Why::Arg { func: param.name.name, param: n.name });
            items.push((str_lit(&n.name, n.span), x));
        }
        Some(TExpr::new(TK::DictLit(items), ty, span))
    }

    /// All names in the dict must be in `names`.
    fn names_in(&mut self, d: TExpr, func: &str, names: Vec<&str>, setup: &mut TBlock, span: Span) {
        let texts = self.t.list(STR);
        let names = names.iter().map(|n| str_lit(n, span)).collect();
        let [needed, names, taken] = [vec![], names, vec![]].map(|xs| TExpr::new(TK::ListLit(xs), texts, span));
        let check = self.prelude_call("__check_names", vec![d, str_lit(func, span), needed, names, taken, boolean(false, span)], span);
        setup.push(TStmt { kind: TS::Expr(check), span });
    }

    #[allow(clippy::too_many_arguments)]
    fn assign_args(
        &mut self,
        name: &str,
        params: &[Shape<'a>],
        args: &[CallArg<'a>],
        given: usize,
        span: Span,
        sig: Sig<'_, 'a>,
        def: Option<Span>,
    ) -> Option<Vec<Option<usize>>> {
        let mut slots: Vec<Option<usize>> = vec![None; params.len()];
        let finish = |s: &Self, d: Diag| {
            let sig = sig(s);
            let d = d.help(format!("the signature is `{sig}`"), format!("bentuknya adalah `{sig}`"));
            match def {
                Some(at) => d.note(at, "defined here", "didefinisikan di sini"),
                None => d,
            }
        };
        let plain = args.iter().filter(|a| a.name.is_none()).count();
        let fixed = params.iter().take_while(|p| !p.star && !p.named);
        let n = fixed.clone().count();
        if plain > n {
            let need = fixed.filter(|p| !p.optional).count();
            let (en, id) = match (need == n, n) {
                (true, 0) => ("no arguments".to_string(), "tidak menerima argumen".to_string()),
                (true, 1) => ("1 argument".to_string(), "menerima 1 argumen".to_string()),
                (true, _) => (format!("{n} arguments"), format!("menerima {n} argumen")),
                (false, _) => (format!("{need} to {n} arguments"), format!("menerima {need} sampai {n} argumen")),
            };
            let at = args.iter().filter(|a| a.name.is_none()).nth(n).map_or(span, |a| a.span());
            let d = finish(self, Diag::error(
                at,
                format!("`{name}` takes {en}, found {given}"),
                format!("`{name}` {id}, ditemukan {given}"),
            ));
            let text = self.too_many_text(name, need, n, plain);
            self.wrong_call(text, d, span);
            return None;
        }
        let mut ok = true;
        let mut next = 0;
        for (i, a) in args.iter().enumerate() {
            let Some(n) = a.name else {
                slots[next] = Some(i);
                next += 1;
                continue;
            };
            match params.iter().position(|p| p.name == n.name) {
                Some(p) if slots[p].is_none() => slots[p] = Some(i),
                Some(_) => {
                    ok = false;
                    let d = Diag::error(
                        n.span,
                        format!("argument `{}` of `{name}` is given twice", n.name),
                        format!("argumen `{}` dari `{name}` diberikan dua kali", n.name),
                    );
                    self.diag(finish(self, d));
                }
                None => {
                    ok = false;
                    let mut d = Diag::error(
                        n.span,
                        format!("`{name}` has no parameter `{}`", n.name),
                        format!("`{name}` tidak punya parameter `{}`", n.name),
                    );
                    d = finish(self, d);
                    if let Some(b) = scan::best_match(&n.name, params.iter().map(|p| &*p.name)) {
                        d = d.help(format!("did you mean `{b}`?"), format!("maksud Anda `{b}`?"));
                    }
                    let text = format!("{}() got an unexpected keyword argument '{}'", self.called_name(name).0, n.name);
                    self.wrong_call(text, d, span);
                }
            }
        }
        if !ok {
            return None;
        }
        let missing: Vec<String> =
            params.iter().zip(&slots).filter(|(p, s)| s.is_none() && !p.optional).map(|(p, _)| format!("`{}`", p.name)).collect();
        if !missing.is_empty() {
            let list = missing.join(", ");
            let (en, id) = if missing.len() == 1 {
                (format!("`{name}` is missing the argument {list}"), format!("`{name}` kekurangan argumen {list}"))
            } else {
                (format!("`{name}` is missing the arguments {list}"), format!("`{name}` kekurangan argumen {list}"))
            };
            let text = self.missing_text(name, missing.iter().map(|m| m.trim_matches('`')).collect());
            self.wrong_call(text, finish(self, Diag::error(span, en, id)), span);
            return None;
        }
        Some(slots)
    }

    /// Puts evaluated arguments into parameter order. `order` lists them as they are evaluated.
    fn arrange(&mut self, order: Vec<(usize, TExpr)>, count: usize) -> (TBlock, Vec<TExpr>) {
        if order.windows(2).all(|w| w[0].0 < w[1].0) {
            return (vec![], order.into_iter().map(|a| a.1).collect());
        }
        let mut setup = vec![];
        let mut out: Vec<Option<TExpr>> = (0..count).map(|_| None).collect();
        for (p, x) in order {
            let x = if x.is_literal() || matches!(x.kind, TK::Lambda(_) | TK::Func(_)) {
                x
            } else {
                let (st, r) = self.temp("arg", x);
                setup.push(st);
                r
            };
            out[p] = Some(x);
        }
        (setup, out.into_iter().flatten().collect())
    }

    /// Uses the expected result type to fix type parameters.
    pub fn hint(&mut self, r: Ty, want: Ty) {
        let mut w = want;
        if let (TyK::Optional(inner), false) = (self.t.get(want), matches!(self.t.kind_ref(r), TyK::Optional(_))) {
            w = inner;
        }
        if let (Some(r), Some(w)) = (self.coro_result(r), self.coro_result(w)) {
            return self.hint(r, w);
        }
        let same = match (self.t.get(r), self.t.get(w)) {
            (TyK::List(_), TyK::List(_)) | (TyK::Set(_), TyK::Set(_)) | (TyK::Dict(..), TyK::Dict(..)) => true,
            (TyK::Optional(_), TyK::Optional(_)) => true,
            (TyK::Tuple(a), TyK::Tuple(b)) => a.len() == b.len(),
            (TyK::Nom(a, _), TyK::Nom(b, _)) => a == b,
            (TyK::Func(a, _), TyK::Func(b, _)) => a.len() == b.len(),
            _ => false,
        };
        if same && !self.t.has_error(w) {
            let mark = self.t.mark();
            if !self.t.unify(r, w) {
                self.t.rollback(mark);
            }
        }
    }

    /// `def __init__(self, body): self.body = body`: when the field holds objects of a base class, so
    /// does a list that is written as the argument.
    fn stored_param(&mut self, def: &'a ast::FuncDef, owner: Ty, p: &'a ast::Param) -> Option<Ty> {
        if &*def.name.name != "__init__" || p.star {
            return None;
        }
        let field = def.body.iter().find_map(|s| match &s.kind {
            ast::StmtKind::Assign { targets, value: Expr { kind: ExprKind::Name(v), .. } } if *v == p.name.name => targets.iter().find_map(|t| match &t.kind {
                ExprKind::Attr { obj, name, .. } if matches!(&obj.kind, ExprKind::Name(o) if &**o == "self") => Some(&name.name),
                _ => None,
            }),
            _ => None,
        })?;
        let ty = self.field(owner, field)?.1;
        let inner = match self.t.get(ty) {
            TyK::List(t) | TyK::Set(t) | TyK::Dict(_, t) => t,
            _ => return None,
        };
        self.is_class(inner).then_some(ty)
    }

    /// Checks the arguments of a call against the parameters of `f`.
    fn bind(
        &mut self,
        f: FnId,
        owner: Option<Ty>,
        targs: &[Ty],
        mut args: Vec<CallArg<'a>>,
        want: Option<Ty>,
        span: Span,
    ) -> Option<Bound> {
        let decl = self.d.func(f);
        let (def, module, has_self): (&'a ast::FuncDef, _, _) = (decl.def, decl.module, decl.has_self());
        let params: &'a [ast::Param] = &def.params[usize::from(has_self)..];
        let nested = decl.nested.as_ref().map(|n| n.generics.clone()).unwrap_or_default();
        let is_std = decl.is_std;
        let name = match (&*def.name.name, owner.map(|o| self.t.kind_ref(o))) {
            ("__init__", Some(TyK::Nom(d, _))) => self.d.ty(*d).name,
            // An object in the place of the function `add`, see `callables.rs`.
            ("__call__", Some(TyK::Nom(d, _))) => match self.d.ty(*d).name.split_once(crate::rebind::MARK) {
                Some((name, _)) => name.into(),
                None => def.name.name,
            },
            _ => def.name.name,
        };
        let mut env = match owner {
            Some(o) => self.owner_generics(f, o),
            None => vec![],
        };
        if !targs.is_empty() && targs.len() != def.generics.len() {
            let n = def.generics.len();
            self.err(
                span,
                format!("`{name}` takes {n} type argument{}, found {}", if n == 1 { "" } else { "s" }, targs.len()),
                format!("`{name}` memerlukan {n} argumen tipe, ditemukan {}", targs.len()),
            );
            self.check_only(&args);
            return None;
        }
        for (i, g) in def.generics.iter().enumerate() {
            let t = targs.get(i).copied().unwrap_or_else(|| self.open(span, i as u32));
            env.push((g.name.clone(), t));
        }
        let mut full = nested;
        full.extend(env.iter().cloned());
        let mut first = vec![];
        if is_std {
            self.pack_named(params, module, &full, &mut args, span);
        } else if let Some(p) = params.last().filter(|p| p.rest) {
            let typed = p.ty.as_ref().filter(|t| matches!(&t.kind, TypeExprKind::Name { args, .. } if !args.is_empty()));
            let ty = typed.map(|t| self.lower_type_in(t, module, &full));
            let ty = ty.or_else(|| self.json_type().filter(|_| self.any_kind.contains(&p.name.span)).map(|t| self.t.dict(STR, t)));
            if ty.is_some() || !self.hand_on(def, &mut args, &mut first, span) {
                self.pack_options(params, ty, &mut args, &mut first, span);
            }
        }
        let at = (!is_std).then_some(def.name.span);
        self.cx().called = Some(f);
        let slots = match in_order(params, &args) {
            Some(slots) => Some(slots),
            None => self.match_args(&name, &Shape::of(params), &mut args, &mut first, true, span, &|s| s.signature(f), at),
        };
        self.cx().called = None;
        let slots = slots?;
        let mut types: Vec<Option<Ty>> = vec![];
        for (i, p) in params.iter().enumerate() {
            types.push(match (&p.ty, owner) {
                // `*args`, `**options`: the call decides.
                _ if any_values(p) => None,
                (Some(te), _) => Some(self.written_type(te, module, &full)),
                (None, Some(o)) => self.inherited_param(f, o, i),
                (None, None) => None,
            });
        }
        if let (Some(w), Some(te), false) = (want, &def.ret, full.is_empty()) {
            let r = self.lower_ret_in(te, module, &full);
            let mut known = vec![];
            types.iter().flatten().for_each(|t| self.t.free_vars(*t, &mut known));
            match self.t.get(r) {
                // `def get[T]() -> T`: nothing but the use of the result can say what T is.
                TyK::Var(v) if !known.contains(&v) && !self.t.has_error(w) => drop(self.t.unify(r, w)),
                _ => self.hint(r, w),
            }
        }
        // `Table(User)` with `kind: type[T]`
        for (p, slot) in params.iter().zip(&slots) {
            let Some(t) = self.loaded.classes.get(&p.name.span) else { continue };
            let Some(Av::E(e)) = slot.map(|i| &args[i].value) else { continue };
            if let (Some(d), Some(g)) = (self.static_entry(e).and_then(|en| en.ty), full.iter().find(|g| g.0 == *t)) {
                let class = self.open_type(d, None, e.span);
                self.t.unify(g.1, class);
            }
        }
        // The functions of heapq change the list they are given; a copy would be of no use.
        let collects = is_std && self.loaded.mods[module.0 as usize].name != "heapq";
        let mut order = vec![];
        let mut failed = false;
        for (i, a) in args.iter().enumerate() {
            let Some(p) = slots.iter().position(|s| *s == Some(i)) else { continue };
            if types[p].is_none() && self.any_kind.contains(&params[p].name.span) {
                types[p] = self.any_values_of(&a.value);
            }
            if let Av::E(e) = &a.value {
                // The copy of a decorator has a type for the function that it gets.
                types[p] = self.named_param(&params[p], e).or(types[p]);
            }
            let x = match a.value {
                Av::E(Expr { kind: ExprKind::GenExp { elt, clauses }, span }) if types[p].is_none() && self.takes_all(f, owner) => {
                    self.list_comp(elt, clauses, None, *span)
                }
                _ => {
                    let mut want = types[p].or_else(|| self.stored_param(def, owner?, &params[p]));
                    if let (None, false, Av::E(e)) = (want, is_std, &a.value) {
                        want = self.any_kind_of_function(e);
                    }
                    if collects && types[p].is_some() && !is_element(&params[p], &full) {
                        self.cx().collecting = match &a.value {
                            Av::E(e) if matches!(e.kind, ExprKind::Cond { .. }) => Some(e.span),
                            _ => None,
                        };
                    }
                    let mut value = a.value.clone();
                    if let (Av::Pack(items, at), true) = (&mut value, any_values(&params[p])) {
                        // `submit(greet, "Ana", "Hi")`: a list does not tell how many arguments `greet` gets,
                        // and in `submit(round, 2.5, 1)` it makes the second one a float.
                        let counted = order.iter().any(|(_, x): &(usize, TExpr)| self.needs_count(x.ty, items.len()) || is_std && self.is_func(x.ty));
                        if let Some(x) = self.pack_mixed(items, counted, *at) {
                            types[p] = Some(x.ty);
                            order.push((p, x));
                            continue;
                        }
                    }
                    match &value {
                        // `halve([1, 2])`: the function may make it a list of floats.
                        Av::E(e) if want.is_none() && !is_std && matches!(e.kind, ExprKind::List(_) | ExprKind::ListComp { .. } | ExprKind::Dict(_) | ExprKind::DictComp { .. }) => {
                            let ty = self.open(e.span, LITERAL_SLOT);
                            let want = self.t.open_var(ty).is_none().then_some(ty);
                            let x = self.av(&value, want);
                            if want.is_none() && !matches!(x.kind, TK::Error) {
                                self.t.unify(ty, x.ty);
                            }
                            x
                        }
                        _ => {
                            let x = self.av(&value, want);
                            // A local function with `*args` or `**options`
                            if want.is_some_and(|w| self.is_json(w)) { self.any_function_part(x) } else { x }
                        }
                    }
                }
            };
            let why = Why::Arg { func: name, param: params[p].name.name };
            let x = self.named_value(&a.value, x, types[p]);
            let x = if is_std && types[p].is_none() && &*params[p].name.name == "key" && params[p].default.is_some() { self.key_or_none(x) } else { x };
            let x = match &params[p].default {
                Some(d) => {
                    self.or_default(&a.value, x, &mut types[p], &why, |s, w| s.in_module(module, full.clone(), |s| s.expr(d, w)))
                }
                None => x,
            };
            if !is_std {
                self.keeps_default(x.ty, types[p].unwrap_or(ERROR), params[p].ty.as_ref());
            }
            let x = match types[p] {
                Some(t) => {
                    let x = match self.t.get(t) {
                        TyK::Dict(..) if module == crate::modules::PRELUDE => {
                            let x = self.as_dict(x, &*name == "update");
                            if matches!(&*name, "update" | "__or__") { self.wider_values(x, t) } else { x }
                        }
                        // An element (`rows.append("ab")`) stays what it is.
                        _ if collects && !is_element(&params[p], &full) => self.collected(x, t),
                        _ => x,
                    };
                    let x = if is_std && full.is_empty() { self.plain_elements(x, t) } else { x };
                    if !full.is_empty() && self.forget_guess(x.ty, t, span) {
                        return None;
                    }
                    self.coerce(x, t, &why)
                }
                None => {
                    let x = self.require_value(x);
                    let x = if is_std && NEED_VALUE.contains(&&*name) && !may_be_none(&name, p, &params[p].name.name) { self.needed(x, Use::of_function(&name)) } else { x };
                    let x = if is_std && self.only_walks(module, &name) { self.steps_of(x) } else { x };
                    if *self.t.kind_ref(x.ty) == TyK::Never {
                        self.err(x.span, "this expression never gives a value", "ekspresi ini tidak pernah menghasilkan nilai");
                        TExpr::error(x.span)
                    } else {
                        let t = self.settle(x.ty);
                        let any = if self.any_kind.contains(&params[p].name.span) { self.any_values(t) } else { None };
                        if !is_std {
                            self.note_kind(params[p].name.span, t);
                        }
                        types[p] = Some(any.unwrap_or(t));
                        if let Some(t) = any { self.coerce(x, t, &why) } else { x }
                    }
                }
            };
            failed |= matches!(x.kind, TK::Error) || self.t.has_error(x.ty);
            order.push((p, x));
        }
        for (p, param) in params.iter().enumerate() {
            let (None, Some(default)) = (slots[p], &param.default) else { continue };
            let why = Why::Arg { func: name, param: param.name.name };
            types[p] = self.in_module(module, full.clone(), |s| s.named_param(param, default)).or(types[p]);
            let x = match types[p] {
                Some(t) => self.in_module(module, full.clone(), |s| s.expr_to(default, t, &why)),
                None => {
                    // `log=print`: as an argument, a function may be a value of any kind.
                    let x = self.in_module(module, full.clone(), |s| {
                        let want = s.any_kind_of_function(default);
                        s.expr(default, want)
                    });
                    types[p] = Some(self.settle(x.ty));
                    x
                }
            };
            failed |= matches!(x.kind, TK::Error) || self.t.has_error(x.ty);
            order.push((p, x));
        }
        if failed {
            return None;
        }
        let (setup, args) = self.arrange(order, params.len());
        first.extend(setup);
        let params = types.into_iter().flatten().collect();
        Some(Bound { env, params, args, setup: first })
    }

    /// Calls `f`, a function or (with a receiver) a method.
    #[allow(clippy::too_many_arguments)]
    /// `sys.exit(main())` is fine when `main` returns nothing: the status is none then.
    fn exit_status(&mut self, mut args: Vec<CallArg<'a>>) -> Vec<CallArg<'a>> {
        if let [CallArg { value, .. }] = &mut args[..] {
            if let Av::E(e @ Expr { kind: ExprKind::Call { .. }, .. }) = *value {
                let x = self.expr(e, None);
                *value = Av::T(match self.t.get(x.ty) {
                    TyK::Unit => block(vec![TStmt { kind: TS::Expr(x), span: e.span }], TExpr::new(TK::None, NONE_T, e.span)),
                    _ => x,
                });
            }
        }
        args
    }

    /// Files of bytes have a type of their own: `open(path, "rb")` calls `__open_bytes`. The same holds for each
    /// function and method of the library with a `mode` that has such a partner.
    fn for_bytes(&self, f: FnId, args: &[CallArg]) -> Option<FnId> {
        let decl = self.d.func(f);
        if !decl.is_std || decl.name().starts_with("__") {
            return None;
        }
        let at = decl.def.params.iter().position(|p| &*p.name.name == "mode")? - usize::from(decl.has_self());
        let mode = args.iter().find(|a| a.name.is_some_and(|n| &*n.name == "mode")).or(args.get(at).filter(|a| a.name.is_none()))?;
        if !matches!(&mode.value, Av::E(Expr { kind: ExprKind::Str(s), .. }) if s.contains('b')) {
            return None;
        }
        let name = format!("__{}_bytes", decl.name());
        match decl.owner {
            FnOwner::None => self.d.scopes[decl.module.0 as usize].get(&*name)?.funcs.first().copied(),
            FnOwner::Type(d) => self.d.find_method(d, &name)?.1.first().copied(),
            FnOwner::Extend(_) => None,
        }
    }

    pub(super) fn call_fn(
        &mut self,
        f: FnId,
        owner: Option<Ty>,
        recv: Option<TExpr>,
        targs: &[Ty],
        mut args: Vec<CallArg<'a>>,
        want: Option<Ty>,
        span: Span,
    ) -> TExpr {
        let class_of = self.cls.take();
        let f = self.for_bytes(f, &args).unwrap_or(f);
        let f = match self.chosen_defaults(f, &args, span) {
            Some(Some(g)) => g,
            Some(None) => f,
            None => return TExpr::error(span),
        };
        if self.d.func(f).is_std && &**self.d.func(f).name() == "exit" {
            args = self.exit_status(args);
        }
        let Some(mut b) = self.bind(f, owner, targs, args, want, span) else {
            if let Some(x) = self.cx().miscounted.take() {
                return x;
            }
            let decl = self.d.func(f);
            // The result type is still useful for finding further mistakes.
            if let (Some(te), true, FnOwner::None) = (&decl.def.ret, decl.def.generics.is_empty(), decl.owner) {
                let (te, module) = (te.clone(), decl.module);
                let n = self.cxr().diags.len();
                let ty = self.lower_ret_in(&te, module, &[]);
                self.cx().diags.truncate(n);
                return TExpr { ty, ..TExpr::error(span) };
            }
            return TExpr::error(span);
        };
        if let (Some(c), Some(cls)) = (class_of, &self.d.func(f).def.cls) {
            b.env.retain(|g| g.0 != cls.name);
            b.env.push((cls.name.clone(), c));
        }
        let is_std = self.d.func(f).is_std;
        if is_std && owner.is_none() && &**self.d.func(f).name() == "next" && !self.may_step(b.params[0]) {
            let shown = self.show(b.params[0]);
            self.diag(
                Diag::error(span, format!("`{shown}` is not an iterator"), format!("`{shown}` bukan iterator"))
                    .help("make one and keep it: `it = iter(xs)`, then `next(it)`", "buat dulu dan simpan: `it = iter(xs)`, lalu `next(it)`"),
            );
            return TExpr::error(span);
        }
        let mut class = None;
        if let (Some(o), Some(r)) = (owner, recv) {
            let mut r = r;
            if !b.setup.is_empty() && !r.is_simple() && self.path_of(&r).is_none() {
                let (st, x) = self.temp("recv", r);
                b.setup.insert(0, st);
                r = x;
            }
            if self.is_class(o) {
                class = Some(r.ty);
            }
            let r = self.upcast_to(r, o);
            b.params.insert(0, o);
            b.args.insert(0, r);
        }
        let env = b.env.clone();
        let params: Vec<Ty> = b.args.iter().map(|a| a.ty).collect();
        let i = self.instantiate(f, owner, b.env, b.params, span);
        self.widen_args(i, &params, span);
        self.linked_result(f, i, &env);
        let linked = self.linked.take();
        // A subclass may override the method with one that returns.
        let open = class.is_some_and(|c| matches!(self.t.kind_ref(c), TyK::Nom(d, _) if !self.d.ty(*d).children.is_empty()));
        let open = open && !self.never_knows(i, f, span);
        if !open && self.is_hook(i) && self.insts[i.ix()].never_returns {
            self.t.unify(self.insts[i.ix()].ret, UNIT);
        }
        let inst = &self.insts[i.ix()];
        // A declared result counts, even if the body can only raise so far.
        let no_result = matches!(self.t.kind_ref(inst.ret), TyK::Unit | TyK::Var(_));
        let ret = if inst.never_returns && !open && no_result { NEVER } else { linked.unwrap_or(inst.ret) };
        if !is_std || b.args.iter().any(|a| self.may_run_code(a.ty, 0)) {
            self.after_call();
        } else if owner.is_some() && !matches!(&**self.d.func(f).name(), "get" | "contains" | "index" | "count" | "keys" | "values" | "items" | "copy") {
            self.forget_items(None);
        }
        let kind = match class {
            Some(c) => {
                let name = self.d.func(f).key();
                // `super().f()` always means the one above: what classes below return does not matter.
                if self.super_at.take_if(|at| *at == span).is_none() {
                    self.virtual_call(c, &name, i);
                }
                TK::CallMethod(i, b.args)
            }
            None => TK::Call(i, b.args),
        };
        block(b.setup, TExpr::new(kind, ret, span))
    }

    /// `self.handlers.setdefault(event, [])` is the list in the dict: what is added to it tells the type of all lists there.
    /// So the result has the type variables of the object and not only what is known of them so far.
    fn linked_result(&mut self, f: FnId, i: InstId, env: &[(Name, Ty)]) {
        let decl = self.d.func(f);
        let ret = self.insts[i.ix()].ret;
        let parts = matches!(self.t.kind_ref(ret), TyK::List(_) | TyK::Dict(..) | TyK::Set(_) | TyK::Optional(_) | TyK::Tuple(_));
        if !parts || !decl.is_std || decl.def.is_async || env.is_empty() || self.cxr().env.is_std {
            return;
        }
        let (module, Some(te)) = (decl.module, &decl.def.ret) else { return };
        let n = self.cxr().diags.len();
        let t = self.lower_ret_in(te, module, env);
        self.cx().diags.truncate(n);
        self.linked = (self.t.zonk(t) == self.t.zonk(ret)).then_some(t);
    }

    /// A value of this type may bring user code into a library function.
    pub fn may_run_code(&self, t: Ty, depth: u32) -> bool {
        if depth > 6 {
            return true;
        }
        let d = depth + 1;
        if let Some(t) = self.long_tuple(t) {
            return self.may_run_code(t, d);
        }
        match self.t.kind_ref(t) {
            TyK::Func(..) | TyK::Nom(..) => true,
            TyK::List(a) | TyK::Set(a) | TyK::Optional(a) | TyK::Weak(a) | TyK::Step(a) => self.may_run_code(*a, d),
            TyK::Dict(a, b) => self.may_run_code(*a, d) || self.may_run_code(*b, d),
            TyK::Tuple(ts) => ts.iter().any(|t| self.may_run_code(*t, d)),
            _ => false,
        }
    }

    /// Calls a prelude function with checked arguments.
    pub fn prelude_call(&mut self, name: &str, args: Vec<TExpr>, span: Span) -> TExpr {
        let fs = self.d.scopes[0].get(name).map(|e| e.funcs.clone()).unwrap_or_default();
        if fs.is_empty() {
            self.err(span, format!("the library has no `{name}`"), format!("pustaka tidak punya `{name}`"));
            return TExpr::error(span);
        }
        let args = args.into_iter().map(|a| CallArg { name: None, value: Av::T(a) }).collect();
        self.call_fns(&fs, None, &[], args, None, span)
    }

    // ------------------------------------------------------ function values

    /// Calls a function value.
    pub fn call_value(&mut self, f: TExpr, name: &str, mut args: Vec<CallArg<'a>>, span: Span) -> TExpr {
        let f = self.hoped_value(f);
        if self.is_mistake(&f) {
            self.check_only(&args);
            return f;
        }
        let f = self.needed(f, Use::Call);
        let ty = self.concrete(f.ty);
        let (ps, r) = match self.t.get(ty) {
            TyK::Error => {
                self.check_only(&args);
                return TExpr::error(span);
            }
            TyK::Func(ps, r) => (ps.to_vec(), r),
            // `f(*args)` does not tell how many parameters `f` has.
            TyK::Var(_) if Self::arg_count(&args).is_none() && self.put_off(ty, f.span) => {
                self.check_only(&args);
                return TExpr::error(span);
            }
            // A decorated local function that calls itself, with values of several types
            TyK::Var(_) if self.any_functions && self.is_slot(&f) && self.program_json().is_some_and(|json| self.t.unify(ty, json)) => {
                return self.run_any(f, args, span);
            }
            TyK::Var(_) => {
                let ps: Vec<Ty> = args.iter().map(|_| self.t.fresh()).collect();
                let r = self.t.fresh();
                let want = self.t.func(ps.clone(), r);
                self.t.unify(ty, want);
                (ps, r)
            }
            TyK::Nom(..) if self.is_json(ty) => {
                return match self.thing_method(&f, "__call__", span, &mut args, None, span) {
                    Some(x) => x,
                    None => self.run_any(f, args, span),
                };
            }
            TyK::Nom(..) if self.find_method(ty, "__call__", None).is_some() || self.each_below_has(ty, "__call__") => {
                return self.method_call(f, "__call__", span, args, None, span);
            }
            TyK::Optional(t) if matches!(self.t.kind_ref(t), TyK::Func(..)) => {
                self.check_only(&args);
                self.diag(
                    Diag::error(f.span, format!("`{name}` may be none"), format!("`{name}` mungkin kosong"))
                        .help("test it with `is not none` first, or write `f!(...)`", "periksa dulu dengan `is not none`, atau tulis `f!(...)`"),
                );
                return TExpr::error(span);
            }
            _ => {
                self.check_only(&args);
                let shown = self.show(ty);
                let d = Diag::error(
                    f.span,
                    format!("`{name}` is a value of type `{shown}`, not a function"),
                    format!("`{name}` adalah nilai bertipe `{shown}`, bukan fungsi"),
                );
                let text = format!("'{}' object is not callable", self.python_name(ty));
                return self.mistake(Raised::Type, false, text, d, span);
            }
        };
        if let Some(n) = args.iter().filter(|a| !a.is_named_rest()).find_map(|a| a.name) {
            self.wants_callables |= !self.strict;
            self.err(
                n.span,
                "a function value takes its arguments by position",
                "nilai fungsi menerima argumen berdasarkan posisi",
            );
            self.check_only(&args);
            return TExpr::error(span);
        }
        let mut setup = vec![];
        if let Some(i) = args.iter().position(|a| a.is_named_rest()) {
            // `fn(*args, **kwargs)`: a function value takes no names, so the dict must be empty.
            if let Av::T(d) = args.remove(i).value {
                self.note_lost_names(&f);
                self.names_in(d, name, vec![], &mut setup, span);
            }
        }
        if Self::arg_count(&args).is_none() {
            self.note_unsure_count(&f);
            let shape: Vec<Shape> = (1..=ps.len()).map(|i| Shape::plain(i.to_string().into(), false)).collect();
            let Some((ss, all)) = self.spread(name, &shape, args, false, span) else { return TExpr::error(span) };
            setup.extend(ss);
            args = all;
        } else if self.settle_arity(ty, args.len(), span) {
            self.check_only(&args);
            return TExpr::error(span);
        }
        if ps.len() != args.len() {
            self.wants_callables |= !self.strict;
            let shown = self.show(ty);
            let text = match args.len() < ps.len() {
                true => format!("{name}() missing {} required positional argument{}", ps.len() - args.len(), if ps.len() == args.len() + 1 { "" } else { "s" }),
                false => self.too_many_text(name, ps.len(), ps.len(), args.len()),
            };
            let d = Diag::error(
                span,
                format!("`{name}` (`{shown}`) takes {} argument{}, found {}", ps.len(), if ps.len() == 1 { "" } else { "s" }, args.len()),
                format!("`{name}` (`{shown}`) menerima {} argumen, ditemukan {}", ps.len(), args.len()),
            );
            let d = match args.len() < ps.len() {
                true => d.help(
                    "pass every argument: default values count only when a function is called by its own name",
                    "berikan semua argumen: nilai default hanya berlaku saat fungsi dipanggil dengan namanya sendiri",
                ),
                false => d,
            };
            self.check_only(&args);
            return self.mistake(Raised::Type, false, text, d, span);
        }
        let mut out = vec![];
        let early = self.is_slot(&f);
        for (i, (a, p)) in args.iter().zip(&ps).enumerate() {
            let x = self.av(&a.value, Some(*p));
            let x = self.require_value(x);
            if early && self.apart(x.ty, *p) {
                // `visit(c)` in a decorated `visit` that was called with a value of another type
                self.wants_callables |= !self.strict;
            }
            if self.is_rest(*p) && self.apart(x.ty, *p) {
                self.wants_callables |= !self.strict;
                self.err(
                    x.span,
                    format!("`{name}` may be a function with `*args`: as a value it takes a list for them"),
                    format!("`{name}` mungkin fungsi dengan `*args`: sebagai nilai ia menerima sebuah list untuk itu"),
                );
                continue;
            }
            self.note_misfit(x.ty, *p);
            self.note_wrong_argument(f.ty, x.ty, *p);
            out.push(self.coerce(x, *p, &Why::Arg { func: name.into(), param: (i + 1).to_string().into() }));
        }
        self.after_call();
        let r = if self.t.open_var(r).is_some() { self.concrete(r) } else { r };
        let kind = match f.kind {
            TK::Func(i) => TK::Call(i, out),
            _ => TK::CallClosure(f.boxed(), out),
        };
        block(setup, TExpr::new(kind, r, span))
    }

    /// The parameter type `p` of a function value may be that of `*args`: one argument must not be taken for the list.
    fn is_rest(&mut self, p: Ty) -> bool {
        if self.rest_types.contains(&p) {
            return true;
        }
        if self.rest_places.is_empty() {
            return false;
        }
        let p = self.t.zonk(p);
        let places: Vec<Ty> = self.sites.iter().filter(|s| s.0.2 == 0 && self.rest_places.contains(&s.0.1)).map(|s| s.1).collect();
        places.into_iter().any(|t| self.t.zonk(t) == p)
    }

    /// Calls a closure that is a local function: names and defaults of its parameters count.
    /// `out.append(add)` where `def add(x, i=i)` is a function in this one: without the default values.
    pub(super) fn local_fn_value(&mut self, e: &'a Expr, v: VarId, want: Option<Ty>) -> Option<TExpr> {
        let def = self.cxr().vars[v.ix()].def?;
        let (least, all) = (def.params.iter().filter(|p| p.default.is_none()).count(), def.params.len());
        if least == all || def.params.iter().any(|p| p.star || p.rest || p.named && p.default.is_none()) {
            return None;
        }
        let count = want.and_then(|w| self.expected(w, |k| if let TyK::Func(ps, _) = k { Some(ps.len()) } else { None }));
        let count = count.or_else(|| self.known_arity(e.span));
        if count == Some(all) {
            return None;
        }
        let declared = self.version_declared(v, def);
        Some(self.lambda_of(LamSrc::Name(e), want, declared, e.span))
    }

    pub(super) fn call_local(&mut self, f: TExpr, v: VarId, def: &'a ast::FuncDef, mut args: Vec<CallArg<'a>>, span: Span) -> TExpr {
        let name = def.name.name.to_string();
        let sig: Sig<'_, 'a> = &|s| s.signature_of(&name, &def.params, def.ret.as_ref());
        let mut first = vec![];
        let shape = Shape::of(&def.params);
        let TyK::Func(ps, _) = self.t.get(f.ty) else { return TExpr::error(span) };
        let typed = |s: &Self, v: Ty| s.t.open_var(v).is_none() && (s.is_json(v) || !def.params.last().is_some_and(any_values));
        let known = ps.last().copied().filter(|t| matches!(self.t.kind_ref(*t), &TyK::Dict(_, v) if typed(self, v)));
        self.pack_options(&def.params, known, &mut args, &mut first, span);
        let Some(slots) = self.match_args(&name, &shape, &mut args, &mut first, true, span, sig, Some(def.name.span)) else {
            return TExpr::error(span);
        };
        let (w, order) = self.version_args(v, def, &args, &slots, span);
        let f = if w == v { f } else { TExpr::new(TK::Var(w), self.var_ty(w), f.span) };
        let TyK::Func(ps, r) = self.t.get(f.ty) else { return TExpr::error(span) };
        let (setup, out) = self.arrange(order, ps.len());
        first.extend(setup);
        self.after_call();
        let r = if self.t.open_var(r).is_some() { self.concrete(r) } else { r };
        block(first, TExpr::new(TK::CallClosure(f.boxed(), out), r, span))
    }

    // -------------------------------------------------------------- methods

    pub fn method_call(&mut self, o: TExpr, name: &str, at: Span, args: Vec<CallArg<'a>>, want: Option<Ty>, span: Span) -> TExpr {
        let o = self.needed_object(o, Use::Attr(name.into()));
        let ty = self.concrete(o.ty);
        if *self.t.kind_ref(ty) == TyK::Error || self.is_mistake(&o) {
            self.check_only(&args);
            return if self.is_mistake(&o) { o } else { TExpr::error(span) };
        }
        if let "__enter" | "__exit" | "__aenter" | "__aexit" = name {
            return self.with_method(o, ty, name, args, span);
        }
        if matches!(name, "_replace" | "_asdict") && self.is_named_tuple(ty) && self.find_method(ty, name, None).is_none() {
            let mut all = vec![CallArg { name: None, value: Av::T(o) }];
            all.extend(args);
            return if name == "_replace" { self.data_replace(name, all, span) } else { self.data_dict(name, all, span) };
        }
        let mut args = args;
        if self.is_json(ty) {
            if crate::aliases::CHANGES.contains(&name) {
                self.changes_inside(&o);
            }
            if matches!(name, "setdefault" | "update") {
                self.takes_key_of(&o, name, &args);
            }
            if let Some(x) = self.thing_method(&o, name, at, &mut args, want, span) {
                return x;
            }
        } else if let TyK::Func(..) = self.t.get(ty) {
            if let Some(x) = self.class_value_call(&o, name, at, &mut args, want, span) {
                return x;
            }
        } else if self.needs_all_params(&args) && self.find_method(ty, name, None).is_some() {
            // `player.hit(*xs, **options)`
            let (first, o) = self.temp("o", o);
            if let TK::Var(v) = o.kind {
                if let Some(f) = self.program_json().and_then(|_| self.any_function(LamSrc::Method(v, name.into()), span)) {
                    let r = self.run_any(f, args, span);
                    return block(vec![first], r);
                }
            }
            return TExpr::error(span);
        }
        let args = match self.set_call(&o, name, at, args, span) {
            Ok(r) => return r,
            Err(args) => args,
        };
        let (o, args) = match self.any_key_call(o, name, args, want, span) {
            Ok(r) => return r,
            Err(call) => call,
        };
        let (name, args) = self.none_default(ty, name, args);
        let asked = matches!(name, "group" | "__getitem__") && args.len() == 1 && self.asked_none.contains(&span);
        let name = if asked && self.find_method(ty, "__group_or_none", None).is_some() { "__group_or_none" } else { name };
        let args = match self.other_default(&o, ty, name, args, want, span) {
            Ok(x) => return x,
            Err(args) => args,
        };
        let args = match self.add_each(&o, ty, name, args, span) {
            Ok(x) => return x,
            Err(args) => args,
        };
        let args = if matches!(name, "update" | "subtract") && args.iter().any(|a| a.name.is_some()) && self.takes_names(ty, name) { self.named_as_dict(args, span) } else { args };
        if let Some((f, owner)) = self.method_for(ty, name, &args) {
            let (o, args) = match self.call_forms(o, f, owner, args, want, span) {
                Ok(x) => return x,
                Err(back) => back,
            };
            if self.d.func(f).is_static {
                // The object is only looked at for its class.
                let first = if o.is_simple() { vec![] } else { vec![TStmt { kind: TS::Expr(o), span }] };
                self.cls = Some(ty);
                let r = self.call_fn(f, Some(owner), None, &[], args, want, span);
                return block(first, r);
            }
            if self.d.func(f).marks.getter {
                let read = self.call_fn(f, Some(owner), Some(o), &[], vec![], None, at);
                let ty = self.concrete(read.ty);
                if matches!(self.t.kind_ref(ty), TyK::Error) || matches!(self.t.kind_ref(ty), TyK::Func(..)) || self.is_callable(ty) {
                    return self.call_value(read, name, args, span);
                }
                self.check_only(&args);
                self.diag(
                    Diag::error(at, format!("`{name}` is a property, not a method"), format!("`{name}` adalah properti, bukan metode"))
                        .help(format!("read it without parentheses: `.{name}`"), format!("baca tanpa tanda kurung: `.{name}`")),
                );
                return TExpr { ty, ..TExpr::error(span) };
            }
            return self.call_fn(f, Some(owner), Some(o), &[], args, want, span);
        }
        let wanted = matches!(name, "__eq__" | "__lt__") as usize;
        if args.len() == wanted && !self.is_class(ty) {
            if let Some(x) = self.built_in_method(&o, name, &args, span) {
                return x;
            }
        }
        let inside = self.tuple_method(o.clone(), name).or_else(|| self.json_inside(&o, name));
        if let Some(o) = inside {
            return self.method_call(o, name, at, args, want, span);
        }
        // `Method.GET.lower()` where `class Method(StrEnum)`
        if self.is_plain_enum(ty) {
            let value = self.plain_value(o);
            return self.method_call(value, name, at, args, want, span);
        }
        if self.field(ty, name).is_none() && self.implied_method(ty, &format!("{}{name}", crate::implied::GET)).is_none() {
            let hook = crate::attr_hooks::hook(crate::attr_hooks::CALL, name);
            if let Some((f, owner)) = self.method_for(ty, &hook, &args) {
                return self.call_fn(f, Some(owner), Some(o), &[], args, want, span);
            }
        }
        if self.each_below_has(ty, name) {
            let &TyK::Nom(d, _) = self.t.kind_ref(ty) else { return TExpr::error(span) };
            let below = self.d.real_children(d);
            return self.call_by_class(o, below, name, at, args, want, span);
        }
        // A field that holds a function, or an error message.
        let ident = Ident { name: name.into(), span: at };
        let place = self.field_of(o, &ident, at, None);
        if matches!(place.kind, TK::Error) || self.is_mistake(&place) {
            self.check_only(&args);
            return TExpr { span, ..place };
        }
        let f = self.narrowed(place);
        let f = self.late_read(f);
        self.call_value(f, name, args, span)
    }

    /// `ty` is the common base class that the compiler has made for some classes, see `unite.rs`, and all of them have
    /// the method, but not in the same form: with other default values.
    pub(super) fn each_below_has(&mut self, ty: Ty, name: &str) -> bool {
        let &TyK::Nom(d, _) = self.t.kind_ref(ty) else { return false };
        let below = self.d.real_children(d);
        let made = self.d.ty(d).name.contains(" | ") && !below.is_empty();
        made && below.iter().all(|c| {
            let found = self.d.find_method(*c, name).and_then(|(_, fs)| fs.first().copied());
            found.is_some_and(|f| !self.d.func(f).is_static && !self.d.func(f).marks.getter)
        })
    }

    /// `show(x)` with a `@singledispatch` whose functions have default values of their own: the function for calls without
    /// these arguments, see `dispatch.rs`. `None`: a mistake.
    fn chosen_defaults(&mut self, f: FnId, args: &[CallArg<'a>], span: Span) -> Option<Option<FnId>> {
        let decl = self.d.func(f);
        if decl.is_std || decl.owner != FnOwner::None || decl.params().iter().all(|p| p.default.is_none() || p.rest) {
            return Some(None);
        }
        let find = |names: &[&Name]| {
            let n = crate::dispatch::without(decl.name(), names.iter().copied());
            self.d.scopes[decl.module.0 as usize].get(&*n).and_then(|e| e.funcs.first().copied())
        };
        let own = decl.params();
        let open: Vec<usize> = (0..own.len()).filter(|i| own[*i].default.is_some() && find(&[&own[*i].name.name]).is_some()).collect();
        if open.is_empty() {
            return Some(None);
        }
        let starred = args.iter().any(|a| a.is_named_rest() || matches!(a.value, Av::Rest(..) | Av::E(Expr { kind: ExprKind::Star(_), .. })));
        let count = args.iter().filter(|a| a.name.is_none()).count();
        let given = |i: usize| !own[i].named && i < count || args.iter().any(|a| a.name.is_some_and(|n| n.name == own[i].name.name));
        let left_out: Vec<&Name> = open.iter().filter(|i| !given(**i)).map(|i| &own[*i].name.name).collect();
        if !starred || left_out.is_empty() {
            return Some(if left_out.is_empty() { None } else { find(&left_out) });
        }
        let p = left_out[0].clone();
        self.err(
            span,
            format!("this call may leave out `{p}`, which has several default values: pass it by name"),
            format!("panggilan ini mungkin tidak memberikan `{p}`, yang punya beberapa nilai default: berikan dengan namanya"),
        );
        None
    }

    /// Where there is an object of the class, the `def` of its method has run and made the default values, see `lasting.rs`.
    pub(super) fn defaults_exist(&mut self, f: FnId) {
        let decl = self.d.func(f);
        let scope = &self.d.scopes[decl.module.0 as usize];
        let names = decl.params().iter().filter_map(|p| match &p.default.as_ref()?.kind {
            ExprKind::Name(n) => crate::lasting::default_of(n).and_then(|_| scope.get(n)?.var),
            _ => None,
        });
        let made: Vec<GlobId> = names.collect();
        for g in made {
            if !self.cxr().flow.globs.contains(&g) {
                self.flow().globs.push(g);
            }
        }
    }

    /// Asks for the class of the object and calls the method of that class.
    #[allow(clippy::too_many_arguments)]
    fn call_by_class(
        &mut self,
        o: TExpr,
        below: Vec<DeclId>,
        name: &str,
        at: Span,
        args: Vec<CallArg<'a>>,
        want: Option<Ty>,
        span: Span,
    ) -> TExpr {
        let (first, o) = self.temp("o", o);
        let mut setup = vec![first];
        let all = self.held_args(args, &mut setup);
        let mut calls = vec![];
        for c in below {
            let t = self.t.mk(TyK::Nom(c, Rc::from([])));
            let sub = TExpr::new(TK::Downcast(o.clone().boxed()), t, span);
            calls.push((t, self.method_call(sub, name, at, all.clone(), want, span)));
        }
        let Some((_, last)) = calls.pop() else { return TExpr::error(span) };
        calls.reverse();
        self.choose_by_class(setup, o, calls, last, span)
    }

    /// `d.pop(key, none)` and `d.get(key, none)` give a `V?` and leave the type of the values alone: they
    /// are the methods without a default.
    fn none_default<'n>(&mut self, ty: Ty, name: &'n str, mut args: Vec<CallArg<'a>>) -> (&'n str, Vec<CallArg<'a>>) {
        let given = matches!(&args[..], [_, CallArg { name: None, value: Av::E(Expr { kind: ExprKind::None, .. }) }]);
        if !given || !matches!(name, "get" | "pop") {
            return (name, args);
        }
        let Some((f, owner)) = self.method_for(ty, name, &args) else { return (name, args) };
        let (def, module, is_std) = (self.d.func(f).def, self.d.func(f).module, self.d.func(f).is_std);
        let (true, Some(te)) = (is_std, def.params.last().and_then(|p| p.ty.as_ref())) else { return (name, args) };
        let env = self.owner_generics(f, owner);
        let want = self.lower_type_in(te, module, &env);
        if matches!(self.t.kind_ref(want), TyK::Optional(_)) || self.from_hook(want).is_some() {
            return (name, args);
        }
        args.pop();
        // `pop` raises an error without a default.
        let quiet = name == "pop" && self.find_method(ty, "__pop_quiet", Some(1)).is_some();
        (if quiet { "__pop_quiet" } else { name }, args)
    }

    /// `dist.get(node, float("inf"))`, `ages.get(name, "unknown")`: the default has another type than the values of
    /// the dict, which keep theirs.
    fn other_default(&mut self, o: &TExpr, ty: Ty, name: &str, args: Vec<CallArg<'a>>, want: Option<Ty>, span: Span) -> Result<TExpr, Vec<CallArg<'a>>> {
        let &TyK::Dict(_, v) = self.t.kind_ref(ty) else { return Err(args) };
        let [CallArg { name: None, value: key @ (Av::E(_) | Av::T(_)) }, CallArg { name: None, value: Av::E(e) }] = &args[..] else { return Err(args) };
        let (key, e) = (key.clone(), *e);
        // Only `float("inf")`: another text may be a mistake, which is one with every key.
        let is_float = |e: &Expr| {
            matches!(&e.kind, ExprKind::Call { callee, args } if matches!(&callee.kind, ExprKind::Name(n) if &**n == "float")
                && matches!(&args[..], [ast::Arg { name: None, value: Expr { kind: ExprKind::Str(s), .. } }] if matches!(s.trim_start_matches('-'), "inf" | "nan")))
        };
        let simple = matches!(e.kind, ExprKind::Int(_) | ExprKind::Float(_) | ExprKind::Str(_) | ExprKind::Bool(_) | ExprKind::Name(_) | ExprKind::Attr { .. } | ExprKind::Index { .. });
        let scalar = |s: &Self, t: Ty| s.t.open_lit(t) || matches!(s.t.kind_ref(t), TyK::Int(_) | TyK::Float(_) | TyK::Str | TyK::Bool);
        // `row.get(key, default)` with `default: str | None`
        let plain = !self.t.has_vars(v) && !matches!(self.t.kind_ref(v), TyK::Optional(_)) && !self.is_json(v);
        if name != "get" || self.cxr().env.is_std || !simple && !is_float(e) || !scalar(self, v) && !plain {
            return Err(args);
        }
        let as_text = self.cxr().as_text == Some(span);
        let before = self.moment();
        let x = self.value(e, None);
        let is_number = |s: &Self, t: Ty| s.t.open_lit(t) || matches!(s.t.kind_ref(t), TyK::Int(_));
        let is_real = |s: &Self, t: Ty| matches!(s.t.kind_ref(t), TyK::Float(_));
        let fits = match (is_number(self, v), is_number(self, x.ty)) {
            (true, true) => true,
            (true, false) => false,
            (false, true) => is_real(self, v),
            _ => self.t.get(v) == self.t.get(x.ty) || is_real(self, v) && is_real(self, x.ty),
        };
        let hoped = match self.t.get(x.ty) {
            TyK::Optional(t) => plain && self.t.get(t) == self.t.get(v),
            _ => false,
        };
        if fits || !hoped && (!scalar(self, v) || !scalar(self, x.ty) && !self.is_json(x.ty)) {
            self.go_back(&before);
            return Err(args);
        }
        let v = self.settle(v);
        let common = match want.filter(|w| self.is_json(*w)) {
            Some(w) => Some(w),
            None if as_text => Some(STR),
            None => self.join_types(v, x.ty).or_else(|| self.mixed(v, x.ty, span)),
        };
        let Some(common) = common else {
            self.go_back(&before);
            return Err(args);
        };
        let key = CallArg { name: None, value: key };
        let got = self.method_call(o.clone(), "get", span, vec![key], None, span);
        let (st, got) = self.temp("got", got);
        let found = unwrap(got.clone(), v, false);
        let [found, x] = [found, x].map(|x| if as_text { self.to_str(x) } else { self.coerce(x, common, &Why::Value) });
        Ok(block(vec![st], TExpr::new(TK::Cond(is_none(got).boxed(), x.boxed(), found.boxed()), common, span)))
    }

    /// What `with` calls at the start and at the end of its block.
    fn with_method(&mut self, o: TExpr, ty: Ty, name: &str, args: Vec<CallArg<'a>>, span: Span) -> TExpr {
        let waits = matches!(name, "__aenter" | "__aexit");
        let (enter, exit) = if waits { ("__aenter__", "__aexit__") } else { ("__enter__", "__exit__") };
        if matches!(name, "__exit" | "__aexit") {
            if self.find_method(ty, exit, None).is_none() {
                return TExpr::error(span);
            }
            let ended = matches!(args.first(), Some(CallArg { value: Av::E(Expr { kind: ExprKind::None, .. }), .. }));
            let mut args = args.into_iter().map(|a| match a.value {
                Av::E(e) => self.value(e, None),
                Av::T(x) => x,
                _ => TExpr::error(span),
            });
            let mut error = args.next().unwrap_or_else(|| TExpr::error(span));
            drop(args);
            let mut setup = vec![];
            if ended && self.frame().ret.gen.is_some() && !self.frame().ret.is_async {
                let closing = self.prelude_call("__closing", vec![], span);
                let e = self.prelude_call("__closed_error", vec![closing], span);
                let (st, e) = self.temp("error", e);
                setup.push(st);
                error = e;
            }
            if self.find_method(ty, exit, None).is_some_and(|(f, _)| self.d.func(f).def.params.len() == 1) {
                return self.method_call(o, exit, span, vec![], None, span);
            }
            let kind = self.prelude_call("__error_kind", vec![error.clone()], span);
            let error = self.prelude_call("__maybe_error", vec![error], span);
            let trace = self.prelude_call("__no_trace", vec![], span);
            let args = [kind, error, trace].map(|x| CallArg { name: None, value: Av::T(x) }).into();
            let call = self.method_call(o, exit, span, args, None, span);
            return if setup.is_empty() { call } else { block(setup, call) };
        }
        if self.find_method(ty, exit, None).is_some() {
            if self.find_method(ty, enter, None).is_some() {
                return self.method_call(o, enter, span, vec![], None, span);
            }
            return o;
        }
        if waits || self.find_method(ty, "close", Some(0)).is_none() {
            let shown = self.show(ty);
            let other = if waits { "__exit__" } else { "__aexit__" };
            let other = self.find_method(ty, other, None).is_some() || waits && self.find_method(ty, "close", Some(0)).is_some();
            if waits {
                let d = Diag::error(span, format!("`async with` cannot be used with `{shown}`"), format!("`async with` tidak bisa dipakai dengan `{shown}`"));
                self.diag(if other {
                    d.help("write `with` without `async`", "tulis `with` (`dengan`) tanpa `async`")
                } else {
                    d.help(
                        "it needs an object with the methods `async def __aenter__` and `async def __aexit__`",
                        "diperlukan objek yang punya metode `async def __aenter__` dan `async def __aexit__`",
                    )
                });
                return TExpr::error(span);
            }
            if other {
                self.diag(
                    Diag::error(span, format!("`with` cannot be used with `{shown}`"), format!("`with` (`dengan`) tidak bisa dipakai dengan `{shown}`"))
                        .help("write `async with`", "tulis `async with` (`asinkron dengan`)"),
                );
                return TExpr::error(span);
            }
            self.diag(
                Diag::error(span, format!("`with` cannot be used with `{shown}`"), format!("`with` (`dengan`) tidak bisa dipakai dengan `{shown}`")).help(
                    "it needs an object with the methods `__enter__` and `__exit__`, or with `close`",
                    "diperlukan objek yang punya metode `__enter__` dan `__exit__`, atau `close`",
                ),
            );
            return TExpr::error(span);
        }
        o
    }

    /// `__getattr__` raises an error for this name, in the subclasses, too.
    fn never_knows(&mut self, i: InstId, f: FnId, span: Span) -> bool {
        if !self.is_hook(i) || !self.insts[i.ix()].never_returns {
            return false;
        }
        let (ret, name) = (self.insts[i.ix()].ret, self.d.func(f).name().clone());
        let args = self.insts[i.ix()].params[1..].to_vec();
        let FnOwner::Type(d) = self.d.func(f).owner else { return false };
        let mut todo = self.d.ty(d).children.clone();
        while let Some(c) = todo.pop() {
            todo.extend(self.d.ty(c).children.iter().copied());
            let own = self.d.ty(c).methods.get(&name).map(|fs| fs[0]);
            let Some(own) = own.filter(|_| self.d.ty(c).generics.is_empty()) else { continue };
            let owner = self.t.mk(TyK::Nom(c, Rc::from([])));
            let k = self.instantiate_method(own, owner, args.clone(), span);
            if !self.insts[k.ix()].never_returns {
                let other = self.insts[k.ix()].ret;
                self.t.unify(ret, other);
                return false;
            }
        }
        true
    }

    /// Members that tuples, structs, enums and optionals have without defining them.
    fn built_in_method(&mut self, o: &TExpr, name: &str, args: &[CallArg<'a>], span: Span) -> Option<TExpr> {
        if let ("__len__", TyK::Tuple(ts)) = (name, self.kind(o.ty)) {
            let n = TExpr::new(TK::Int(ts.len() as i128), INT, span);
            return Some(if o.is_simple() {
                n
            } else {
                block(vec![self.temp("t", o.clone()).0], n)
            });
        }
        if !matches!(self.kind(o.ty), TyK::Tuple(_) | TyK::Nom(..) | TyK::Optional(_) | TyK::Bool | TyK::Func(..)) {
            return None;
        }
        let op = match name {
            "__hash__" => Op::Hash,
            "__str__" => Op::Str,
            "__repr__" => Op::Repr,
            "__eq__" | "__lt__" => {
                let b = match &args[0].value {
                    Av::E(e) => self.value(e, Some(o.ty)),
                    v => self.av(v, None),
                };
                let op = if name == "__eq__" { ast::CmpOp::Eq } else { ast::CmpOp::Lt };
                return Some(self.cmp_typed(op, o.clone(), b, span));
            }
            _ => return None,
        };
        self.need(op, o.ty, span);
        if self.may_run_code(o.ty, 0) {
            self.after_call();
        }
        let x = o.clone().boxed();
        Some(match op {
            Op::Hash => TExpr::new(TK::Hash(x), INT, span),
            Op::Str => TExpr::new(TK::ToStr(x), STR, span),
            _ => TExpr::new(TK::Repr(x), STR, span),
        })
    }

    pub fn method_call_ast(&mut self, o: TExpr, name: &str, args: &'a [Expr], span: Span) -> TExpr {
        let args = args.iter().map(|a| CallArg { name: None, value: Av::E(a) }).collect();
        self.method_call(o, name, span, args, None, span)
    }

    pub fn call_static(&mut self, f: FnId, owner: Ty, args: Vec<TExpr>, span: Span) -> TExpr {
        let args = args.into_iter().map(|a| CallArg { name: None, value: Av::T(a) }).collect();
        self.call_fn(f, Some(owner), None, &[], args, None, span)
    }

    pub fn method_call_typed(&mut self, o: TExpr, name: &str, args: Vec<TExpr>, span: Span) -> TExpr {
        let args = args.into_iter().map(|a| CallArg { name: None, value: Av::T(a) }).collect();
        self.method_call(o, name, span, args, None, span)
    }

    /// `obj.method` without a call.
    pub fn method_value(&mut self, o: TExpr, name: &Ident, span: Span, want: Option<Ty>) -> TExpr {
        let (st, r) = self.temp("self", o);
        let TK::Var(v) = r.kind else { return TExpr::error(span) };
        let f = self.lambda(LamSrc::Method(v, name.name.clone()), want, span);
        block(vec![st], f)
    }

    /// `self.method(...)` while a struct is being built from separate variables.
    pub(super) fn struct_init_call(&mut self, o: TExpr, name: &Ident, args: Vec<CallArg<'a>>, want: Option<Ty>, span: Span) -> TExpr {
        let ty = o.ty;
        let vars = self.cxr().init.as_ref().and_then(|i| i.struct_fields.clone()).unwrap_or_default();
        let (st, r) = self.temp("self", o);
        let mut ss = vec![st];
        let x = self.method_call(r.clone(), &name.name, name.span, args, want, span);
        let result = if matches!(self.t.kind_ref(x.ty), TyK::Unit | TyK::Never) {
            ss.push(TStmt { kind: TS::Expr(x), span });
            nothing(span)
        } else {
            let (st, x) = self.temp("r", x);
            ss.push(st);
            x
        };
        // The method may have changed the fields.
        for (i, (_, t)) in self.fields(ty).into_iter().enumerate() {
            let value = TExpr::new(TK::Field(r.clone().boxed(), i as u32), t, span);
            ss.push(TStmt { kind: TS::Assign(TExpr::new(TK::Var(vars[i]), t, span), value), span });
        }
        let (ty, span) = (result.ty, result.span);
        TExpr::new(TK::Block(ss, result.boxed()), ty, span)
    }

    /// `Type.name(...)`: variants, static methods, `values()` of an enum.
    fn type_call(&mut self, callee: &'a Expr, d: DeclId, name: &'a Ident, mut args: Vec<CallArg<'a>>, want: Option<Ty>, span: Span) -> TExpr {
        if let Some(v) = self.d.ty(d).variants.iter().position(|v| v.is_named(&name.name)) {
            let ty = self.open_type(d, want, span);
            // `Status.PAID()` where the members have `__call__`
            if self.d.ty(d).variants[v].fields.is_empty() && self.is_callable(ty) {
                let member = TExpr::new(TK::EnumLit(v as u32, vec![]), ty, callee.span);
                return self.call_value(member, &name.name, args, span);
            }
            return self.construct_variant(ty, v, args, span);
        }
        // `Base.__init__(self, x)` is `super().__init__(x)`.
        let on_self = matches!(args.first(), Some(CallArg { name: None, value: Av::E(e) }) if matches!(&e.kind, ExprKind::Name(n) if &**n == "self"));
        let above = if on_self { self.class_above().and_then(|b| self.in_line(b, d)) } else { None };
        if let (Some(base), "__init__", None) = (above, &*name.name, self.d.find_method(d, &name.name)) {
            return self.call_above(Some(base), name, args.split_off(1), want, span);
        }
        if let Some((_, fs)) = self.d.find_method(d, &name.name) {
            let f = self.pick_for(fs, &args);
            let decl = self.d.func(f);
            let type_name = self.d.ty(d).name.clone();
            if decl.is_static {
                let mut owner = self.open_type(d, None, span);
                self.cls = Some(owner);
                if let FnOwner::Type(t) = self.d.func(f).owner {
                    let at = self.in_line(owner, t).unwrap_or(owner);
                    owner = self.visible(at);
                }
                return self.call_fn(f, Some(owner), None, &[], args, want, span);
            }
            let is_link = |s: &Self, t: Ty| matches!(s.t.kind_ref(t), TyK::Nom(c, _) if *c != d);
            if let Some(base) = above.filter(|b| &*name.name == "__init__" || is_link(self, *b)) {
                return self.call_above(Some(base), name, args.split_off(1), want, span);
            }
            if &*name.name != "__init__" {
                let ty = self.open_type(d, None, span);
                if let Some(x) = self.unbound_call(ty, name, &mut args, want, span) {
                    return x;
                }
            }
            self.check_only(&args);
            self.diag(
                Diag::error(
                    name.span,
                    format!("`{}` needs an object of type `{type_name}`", name.name),
                    format!("`{}` memerlukan objek bertipe `{type_name}`", name.name),
                )
                .help(
                    "call it on an object, or mark the method with `@static`",
                    "panggil lewat sebuah objek, atau tandai metodenya dengan `@static`",
                ),
            );
            return TExpr::error(span);
        }
        if let Some((f, owner)) = {
            let ty = self.open_type(d, None, span);
            self.method_for(ty, &name.name, &args).filter(|(f, _)| self.d.func(*f).is_static)
        } {
            return self.call_fn(f, Some(owner), None, &[], args, want, span);
        }
        if self.d.ty(d).kind == TypeKind::Enum && &*name.name == "values" && args.is_empty() {
            return self.enum_values(d, span);
        }
        if self.d.ty(d).kind == TypeKind::Class && &*name.name == "mro" && args.is_empty() {
            return self.class_line(d, false, span);
        }
        self.check_only(&args);
        // Constants that hold a function, and the error message for unknown names.
        let f = self.value(callee, None);
        if matches!(f.kind, TK::Error) {
            return TExpr::error(span);
        }
        self.call_value(f, &callee_name(callee), args, span)
    }

    /// All values of an enum, in the order of the declaration.
    pub(super) fn enum_values(&mut self, d: DeclId, span: Span) -> TExpr {
        let ty = self.open_type(d, None, span);
        if let Ok(x) = self.enum_lookup(ty, "__values__", vec![], span) {
            return x;
        }
        if let Some(v) = self.d.ty(d).variants.iter().find(|v| !v.fields.is_empty()) {
            let v = v.name.name.clone();
            self.err(
                span,
                format!("`values()` works only for enums without fields; `{v}` has some"),
                format!("`values()` hanya untuk enum tanpa atribut; `{v}` memilikinya"),
            );
            return TExpr::error(span);
        }
        let n = self.d.ty(d).variants.len() as u32;
        let items = (0..n).map(|i| TExpr::new(TK::EnumLit(i, vec![]), ty, span)).collect();
        let list = self.t.list(ty);
        TExpr::new(TK::ListLit(items), list, span)
    }

    /// `Color(1)` and `Color["RED"]` of an enum that has these ways to find a value.
    pub(super) fn enum_lookup(&mut self, ty: Ty, by: &str, args: Vec<CallArg<'a>>, span: Span) -> Result<TExpr, Vec<CallArg<'a>>> {
        match self.method_for(ty, by, &args).filter(|(f, _)| self.d.func(*f).is_static) {
            Some((f, owner)) => Ok(self.call_fn(f, Some(owner), None, &[], args, None, span)),
            None => Err(args),
        }
    }

    /// The class where `super()` begins to look.
    fn class_above(&mut self) -> Option<Ty> {
        let (class, owner) = (self.cxr().env.self_ty?, self.cxr().env.owner?);
        let at = self.in_line(class, owner)?;
        self.base_type(at)
    }

    /// `e` is `super()` or `super(A, self)`: the class where it begins to look.
    pub(super) fn super_base(&mut self, e: &'a Expr) -> Option<Option<Ty>> {
        if is_super(e) {
            return Some(self.class_above());
        }
        let ExprKind::Call { callee, args } = &e.kind else { return None };
        let [ast::Arg { value: class, name: None }, ast::Arg { value: me, name: None }] = &args[..] else { return None };
        let named = |e: &Expr, name: &str| matches!(&e.kind, ExprKind::Name(n) if &**n == name);
        if !named(callee, "super") || !named(me, "self") {
            return None;
        }
        let from = self.static_entry(class)?.ty?;
        let own = self.cxr().env.self_ty?;
        let at = self.in_line(own, from)?;
        Some(self.base_type(at))
    }

    /// `super().size`: a property, a class attribute or a field of a class above.
    pub(super) fn super_attr(&mut self, obj: &'a Expr, name: &'a Ident, span: Span) -> Option<TExpr> {
        let base = self.super_base(obj)??;
        let (Some(class), Res::Var(me)) = (self.cxr().env.self_ty, self.resolve("self")) else { return None };
        let me = TExpr::new(TK::Var(me), class, span);
        if let Some((f, owner)) = self.getter(base, &name.name) {
            let me = self.upcast_to(me, owner);
            self.super_at = Some(span);
            let r = self.call_fn(f, Some(owner), Some(me), &[], vec![], None, span);
            return Some(Self::devirtualize(r));
        }
        let mut at = Some(base);
        while let Some(t) = at {
            let &TyK::Nom(d, _) = self.t.kind_ref(t) else { break };
            if let Some(g) = self.d.ty(d).consts.iter().find(|c| c.0 == name.name).map(|c| c.1) {
                return Some(self.read_global(g, span, false));
            }
            at = self.base_type(t);
        }
        let i = self.fields(base).iter().position(|f| f.0 == name.name)?;
        let ty = self.fields(class)[i].1;
        Some(TExpr::new(TK::Field(me.boxed(), i as u32), ty, span))
    }

    fn super_call(&mut self, base: Option<Ty>, name: &'a Ident, args: Vec<CallArg<'a>>, want: Option<Ty>, span: Span) -> TExpr {
        if base.is_none() && &*name.name == "__init__" && self.cxr().init.is_some() {
            // The one of `object`; a class with other base classes may come between.
            let mut setup = vec![];
            for a in &args {
                match (&a.value, a.name) {
                    (Av::T(d), Some(n)) if is_named_rest(n) => self.names_in(d.clone(), "__init__", vec![], &mut setup, span),
                    (_, Some(n)) if self.arg_names.contains_key(&n.name) => {
                        let class = self.cxr().env.self_ty.map(|t| self.show(t)).unwrap_or_default();
                        self.err(
                            n.span,
                            format!("no `__init__` of `{class}` and its base classes takes the argument `{}`", n.name),
                            format!("tidak ada `__init__` milik `{class}` dan kelas-kelas induknya yang menerima argumen `{}`", n.name),
                        );
                        return TExpr::error(span);
                    }
                    _ => return self.call_above(base, name, args, want, span),
                }
            }
            return block(setup, nothing(span));
        }
        self.call_above(base, name, args, want, span)
    }

    /// Calls the method that `base` has, for `self`.
    fn call_above(&mut self, base: Option<Ty>, name: &'a Ident, args: Vec<CallArg<'a>>, want: Option<Ty>, span: Span) -> TExpr {
        let class = self.cxr().env.self_ty.filter(|_| self.cxr().env.owner.is_some());
        if &*name.name == "__init_subclass__" {
            // `object` has one that does nothing.
            let found = base.and_then(|b| self.method_for(b, &name.name, &args));
            let Some((f, owner)) = found else { return nothing(span) };
            self.cls = self.cxr().env.generics.iter().find(|g| self.d.cls_names.contains(&g.0)).map(|g| g.1).or(class);
            return self.call_fn(f, Some(owner), None, &[], args, want, span);
        }
        let me = match self.resolve("self") {
            Res::Var(v) => Some(v),
            _ => None,
        };
        // `super().create()` in a class method goes on with the same `cls`, as does a static method through `super()`.
        let cls = self.cxr().env.generics.iter().find(|g| self.d.cls_names.contains(&g.0)).map(|g| g.1);
        if let (Some(b), true) = (base, me.is_some() || cls.is_some()) {
            if let Some((f, owner)) = self.method_for(b, &name.name, &args).filter(|(f, _)| self.d.func(*f).is_static) {
                self.cls = cls.or(class);
                return self.call_fn(f, Some(owner), None, &[], args, want, span);
            }
        }
        let (Some(class), Some(base), Some(me)) = (class, base, me) else {
            self.check_only(&args);
            self.err(
                span,
                "`super()` works only in methods of a class that inherits from another",
                "`super()` hanya bisa dipakai di metode kelas yang mewarisi kelas lain",
            );
            return TExpr::error(span);
        };
        let named = matches!(&*name.name, "__init__" | "update") && (args.iter().any(|a| a.name.is_some()) || matches!(args[..], [CallArg { value: Av::Rest(..), .. }]));
        let mut args = if named && self.takes_names(base, &name.name) { self.named_as_dict(args, span) } else { args };
        let seen = self.visible(base);
        let me = self.upcast_to(TExpr::new(TK::Var(me), class, span), seen);
        if &*name.name != "__init__" {
            let from = match self.t.get(base) {
                TyK::Nom(d, _) => Some(d),
                _ => None,
            };
            let gives = self.self_call(from, &name.name, span);
            let found = self.method_for(base, &name.name, &args);
            let Some((f, owner)) = found.filter(|m| !self.is_implied(m.0)) else {
                self.check_only(&args);
                let shown = self.show(base);
                self.err(
                    name.span,
                    format!("the base class `{shown}` has no method `{}`", name.name),
                    format!("kelas induk `{shown}` tidak punya metode `{}`", name.name),
                );
                return TExpr::error(span);
            };
            self.super_at = Some(span);
            self.runs_empty(f);
            let r = self.call_fn(f, Some(owner), Some(me), &[], args, want, span);
            self.flow().fields.extend(gives);
            return Self::devirtualize(r);
        }
        if self.cxr().init.is_none() {
            self.check_only(&args);
            self.err(
                span,
                "`super().__init__` can only be called directly in `__init__`",
                "`super().__init__` hanya bisa dipanggil langsung di `__init__`",
            );
            return TExpr::error(span);
        }
        if let Some(r) = self.error_init(&me, base, &mut args, span) {
            return r;
        }
        let count = self.fields(base).len() as u32;
        match self.method_for(base, "__init__", &args) {
            Some((f, owner)) => {
                let Some(b) = self.bind(f, Some(owner), &[], args, None, span) else { return TExpr::error(span) };
                let mut params = b.params;
                params.insert(0, owner);
                let i = self.instantiate(f, Some(owner), b.env, params, span);
                let unset = self.insts[i.ix()].unset.clone();
                self.flow().fields.extend((0..count).filter(|i| !unset.contains(i)));
                if self.insts[i.ix()].leaks_self {
                    let from = match self.t.get(base) {
                        TyK::Nom(d, _) => Some(d),
                        _ => None,
                    };
                    let gives = self.self_call(from, "__init__", span);
                    self.flow().fields.extend(gives);
                }
                let mut args = b.args;
                args.insert(0, self.upcast_to(me, owner));
                self.after_call();
                let call = TExpr::new(TK::Call(i, args), UNIT, span);
                TExpr::new(TK::Block(b.setup, call.boxed()), UNIT, span)
            }
            // The one of `object`: the fields that a mixin only declares are set by the class.
            None if args.is_empty() && self.d_of(base).is_some_and(|d| !self.d.is_method(d, "__is_data")) => nothing(span),
            None => {
                // The constructor the base class gets by itself: one parameter per field.
                let own = self.constructor_of(base);
                let all: Vec<Name> = self.fields(base).into_iter().map(|f| f.0).collect();
                let at: Vec<u32> = self.fields(own).iter().filter_map(|f| all.iter().position(|n| *n == f.0)).map(|i| i as u32).collect();
                let Some((mut ss, values, given)) = self.field_args(own, args, span) else { return TExpr::error(span) };
                // `code = 101` in a subclass stays: the constructor of an error sets only what it is given.
                let is_error = self.d_of(own).is_some_and(|d| self.d.error_class.is_some_and(|e| self.d.is_a(d, e)));
                for ((i, v), _) in at.iter().zip(values).zip(given).filter(|(_, given)| *given || !is_error) {
                    let place = TExpr::new(TK::Field(me.clone().boxed(), *i), v.ty, span);
                    ss.push(TStmt { kind: TS::Assign(place, v), span });
                }
                self.flow().fields.extend(at);
                TExpr::new(TK::Block(ss, nothing(span).boxed()), UNIT, span)
            }
        }
    }

    /// The class whose constructor `super().__init__(...)` calls when no class from `base` on has an `__init__`:
    /// that of a data class takes its own fields, not those that stand above it in the line of `class D(A, B)`.
    fn constructor_of(&mut self, base: Ty) -> Ty {
        let mut at = Some(base);
        while let Some(t) = at {
            let real = self.real_type(t);
            let Some(d) = self.d_of(real) else { break };
            if self.d.is_method(d, "__is_data") || self.d.error_class.is_some_and(|e| self.d.is_a(d, e)) {
                return real;
            }
            at = self.base_type(t);
        }
        base
    }

    /// Calls the method itself, even if a subclass overrides it.
    pub(super) fn devirtualize(e: TExpr) -> TExpr {
        let kind = match e.kind {
            TK::CallMethod(i, args) => TK::Call(i, args),
            TK::Block(ss, v) => TK::Block(ss, Self::devirtualize(*v).boxed()),
            k => k,
        };
        TExpr { kind, ..e }
    }

    // --------------------------------------------------------- constructors

    /// `name@own` of a class whose property `name` does not read it, see `attr_props.rs`.
    fn is_behind_property(&self, ty: Ty, field: &str) -> bool {
        let shown = crate::attr_props::shown(field);
        let &TyK::Nom(d, _) = self.t.kind_ref(ty) else { return false };
        let reads = |f: &FnId| self.d.func(*f).def.body.iter().any(|s| scan::stmt_exprs(s).any(|e| matches!(&e.kind, ExprKind::Attr { name, .. } if *name.name == *field)));
        shown != field && self.d.find_method(d, shown).is_some_and(|(_, fs)| fs.iter().all(|f| self.d.func(*f).marks.getter && !reads(f)))
    }

    /// Values for all fields of a type without `__init__`, in field order.
    /// Also which of them the call gives.
    pub(super) fn field_args(&mut self, ty: Ty, mut args: Vec<CallArg<'a>>, span: Span) -> Option<(TBlock, Vec<TExpr>, Vec<bool>)> {
        let all = self.fields(ty);
        // Nobody reads `name: str` of a base class below a `@property def name(self)`, so nobody has to give it.
        let unread: Vec<bool> = (0..all.len()).map(|i| !self.has_default(ty, i as u32) && self.is_behind_property(ty, &all[i].0) && self.has_zero(all[i].1)).collect();
        let fields: Vec<(Name, Ty)> = all.into_iter().map(|f| (crate::attr_props::shown(&f.0).into(), f.1)).collect();
        let name = match self.t.kind_ref(ty) {
            TyK::Nom(d, _) => self.d.ty(*d).name,
            _ => Name::default(),
        };
        let mut given = vec![];
        let mut shape = vec![];
        for (i, (n, _)) in fields.iter().enumerate() {
            let default = self.has_default(ty, i as u32);
            if !unread[i] && !super::errors::HIDDEN_FIELDS.contains(&&**n) {
                given.push(i);
                shape.push(Shape::plain(n.clone(), default));
            }
        }
        let sig: Sig<'_, 'a> = &|s| {
            let show = |(i, p): (&usize, &Shape)| {
                let (n, t) = &fields[*i];
                format!("{n}: {}{}", s.show(*t), if p.optional { " = ..." } else { "" })
            };
            let shown: Vec<String> = given.iter().zip(&shape).map(show).collect();
            format!("{name}({})", shown.join(", "))
        };
        let def = match self.t.get(ty) {
            TyK::Nom(d, _) if !self.is_std_mod(self.d.ty(d).module) => Some(self.d.ty(d).span),
            _ => None,
        };
        let mut first = vec![];
        let found = self.match_args(&name, &shape, &mut args, &mut first, true, span, sig, def)?;
        let mut slots = vec![None; fields.len()];
        given.into_iter().zip(found).for_each(|(i, s)| slots[i] = s);
        let mut order = vec![];
        let mut failed = false;
        for (i, a) in args.iter().enumerate() {
            let Some(p) = slots.iter().position(|s| *s == Some(i)) else { continue };
            let t = fields[p].1;
            let x = self.av(&a.value, Some(t));
            let x = self.require_value(x);
            let why = Why::Arg { func: name, param: fields[p].0 };
            let x = self.named_value(&a.value, x, Some(t));
            let x = self.or_default(&a.value, x, &mut Some(t), &why, |s, _| {
                s.field_default(ty, p as u32).unwrap_or_else(|| TExpr::error(span))
            });
            if self.forget_guess(x.ty, t, span) {
                return None;
            }
            self.field_keeps_default(x.ty, ty, p as u32);
            let x = self.coerce(x, t, &why);
            self.share_literals(t);
            failed |= matches!(x.kind, TK::Error);
            order.push((p, x));
        }
        for (p, s) in slots.iter().enumerate() {
            if s.is_none() {
                let x = match unread[p] {
                    true => TExpr::new(TK::Zero, fields[p].1, span),
                    false => self.field_default(ty, p as u32)?,
                };
                failed |= matches!(x.kind, TK::Error);
                order.push((p, x));
            }
        }
        if failed {
            return None;
        }
        let (setup, mut values) = self.arrange(order, fields.len());
        first.extend(setup);
        let mut passed: Vec<bool> = slots.iter().map(|s| s.is_some()).collect();
        // `Problem(message="bad", code=5)`
        let at = |n: &str| fields.iter().position(|f| &*f.0 == n);
        if let (Some(message), Some(text), Some(is)) = (at("message").filter(|i| slots[*i].is_some()), at("__text"), at("__given")) {
            values[message] = self.hold(values[message].clone(), &mut first);
            values[text] = values[message].clone();
            values[is] = boolean(true, span);
            (passed[text], passed[is]) = (true, true);
        }
        Some((first, values, passed))
    }

    fn construct(&mut self, ty: Ty, args: Vec<CallArg<'a>>, _want: Option<Ty>, span: Span, at: Span) -> TExpr {
        let &TyK::Nom(d, _) = self.t.kind_ref(ty) else { return TExpr::error(span) };
        let kind = self.d.ty(d).kind;
        if kind == TypeKind::Enum {
            let args = match self.enum_lookup(ty, "__of__", args, span) {
                Ok(x) => return x,
                Err(args) => args,
            };
            self.check_only(&args);
            let name = self.d.ty(d).name.clone();
            let v = self.d.ty(d).variants.first().map_or(String::new(), |v| v.name.name.to_string());
            self.err(
                at,
                format!("an enum value is written with its variant, for example `{name}.{v}`"),
                format!("nilai enum ditulis dengan variannya, misalnya `{name}.{v}`"),
            );
            return TExpr::error(span);
        }
        let bare = args.iter().any(|a| a.name.is_some_and(|n| &*n.name == crate::own_new::BARE));
        let args = match self.maker(d) {
            Some(_) if bare => args.into_iter().filter(|a| a.name.is_none_or(|n| &*n.name != crate::own_new::BARE)).collect(),
            Some(made) => match self.enum_lookup(ty, &made, args, span) {
                Ok(x) => return x,
                Err(args) => args,
            },
            None => args,
        };
        // Even if the arguments are wrong the type is known.
        let failed = TExpr { ty, ..TExpr::error(span) };
        if let Some(f) = self.missing_method(d) {
            let (class, method) = (self.d.ty(d).name.clone(), self.d.func(f).def.name.clone());
            self.check_only(&args);
            let diag = Diag::error(
                at,
                format!("`{class}` is abstract: it has no `{}`", method.name),
                format!("`{class}` abstrak: tidak punya `{}`", method.name),
            )
            .note(method.span, "the abstract method", "metode abstraknya")
            .help(
                format!("define `{}` in the class, or create an object of a subclass that does", method.name),
                format!("definisikan `{}` di kelas itu, atau buat objek dari kelas turunan yang memilikinya", method.name),
            );
            let names = self.missing_methods(d);
            let s = if names.len() > 1 { "s" } else { "" };
            let names = names.join("', '");
            let text = format!("Can't instantiate abstract class {class} without an implementation for abstract method{s} '{names}'");
            let x = self.mistake(Raised::Type, true, text, diag, span);
            return self.mistake_as(x, ty);
        }
        let named = args.iter().any(|a| a.name.is_some_and(|n| !matches!(&*n.name, "items" | "default_factory")));
        let mut args = if named && self.takes_names(ty, "__init__") { self.named_as_dict(args, span) } else { args };
        if let Some(x) = self.exit_object(ty, &mut args, span) {
            return x;
        }
        self.note_os_error(ty, args.len());
        if let Some(x) = self.error_object(ty, &mut args, span) {
            return x;
        }
        match self.method_for(ty, "__init__", &args) {
            Some((f, owner)) => {
                let lost = self.lost_args(ty, f, &args);
                let Some(b) = self.bind(f, Some(owner), &[], args, None, span) else { return self.cx().miscounted.take().unwrap_or(failed) };
                let mut params = b.params;
                params.insert(0, owner);
                let given: Vec<Ty> = b.args.iter().map(|a| a.ty).collect();
                let init = self.instantiate(f, Some(owner), b.env, params, span);
                self.widen_args(init, &given, span);
                self.after_call();
                let call = if kind == TypeKind::Struct {
                    TK::Call(init, b.args)
                } else {
                    let c = self.ctor(ty, Some(init), span);
                    self.mark_constructed(ty, span);
                    if let Some(n) = lost {
                        let made = |args| TExpr::new(TK::Call(c, args), ty, span);
                        let e = self.with_lost_args(ty, f, n, b.args, made, span);
                        return block(b.setup, e);
                    }
                    TK::Call(c, b.args)
                };
                block(b.setup, TExpr::new(call, ty, span))
            }
            None => {
                if let Some(d) = self.misspelt_init(ty).filter(|_| !args.is_empty() && self.fields(ty).is_empty()) {
                    self.check_only(&args);
                    self.diag(d);
                    return TExpr::error(span);
                }
                let Some((setup, values, _)) = self.field_args(ty, args, span) else { return failed };
                if kind == TypeKind::Struct {
                    return block(setup, TExpr::new(TK::StructLit(values), ty, span));
                }
                let c = self.ctor(ty, None, span);
                self.mark_constructed(ty, span);
                block(setup, TExpr::new(TK::Call(c, values), ty, span))
            }
        }
    }

    /// The method that makes the objects of this class, see `own_new.rs`.
    fn maker(&self, d: DeclId) -> Option<String> {
        let t = self.d.ty(d);
        Some(crate::own_new::made_name(&t.name)).filter(|n| t.methods.contains_key(&**n))
    }

    /// Creates an object of a library class.
    pub fn construct_std(&mut self, class: &str, args: Vec<TExpr>, span: Span) -> TExpr {
        let Some(d) = self.d.scopes[0].get(class).and_then(|e| e.ty) else { return TExpr::error(span) };
        let ty = self.t.mk(TyK::Nom(d, Rc::from([])));
        let args = args.into_iter().map(|a| CallArg { name: None, value: Av::T(a) }).collect();
        self.construct(ty, args, None, span, span)
    }

    pub(super) fn construct_from(&mut self, ty: Ty, args: Vec<CallArg<'a>>, span: Span) -> TExpr {
        self.construct(ty, args, None, span, span)
    }

    pub fn construct_type(&mut self, ty: Ty, span: Span) -> TExpr {
        self.construct(ty, vec![], None, span, span)
    }

    fn construct_variant(&mut self, ty: Ty, v: usize, mut args: Vec<CallArg<'a>>, span: Span) -> TExpr {
        let &TyK::Nom(d, _) = self.t.kind_ref(ty) else { return TExpr::error(span) };
        let decl = &self.d.ty(d).variants[v];
        let name = decl.name.name;
        let shape: Vec<Shape> = decl
            .fields
            .iter()
            .enumerate()
            .map(|(i, f)| Shape::plain(f.0.as_ref().map_or_else(|| (i + 1).to_string().into(), |n| n.name.clone()), false))
            .collect();
        let sig: Sig<'_, 'a> = &|_| {
            let show = |f: &(Option<ast::Ident>, TypeExpr)| match &f.0 {
                Some(n) => format!("{}: {}", n.name, show_te(&f.1)),
                None => show_te(&f.1),
            };
            format!("{name}({})", decl.fields.iter().map(show).collect::<Vec<_>>().join(", "))
        };
        let def = decl.name.span;
        let mut first = vec![];
        let Some(slots) = self.match_args(&name, &shape, &mut args, &mut first, false, span, sig, Some(def)) else {
            return TExpr { ty, ..TExpr::error(span) };
        };
        let types = self.variant_fields(ty, v);
        let mut order = vec![];
        for (i, a) in args.iter().enumerate() {
            let Some(p) = slots.iter().position(|s| *s == Some(i)) else { continue };
            let x = self.av(&a.value, Some(types[p]));
            let x = self.require_value(x);
            order.push((p, self.coerce(x, types[p], &Why::Arg { func: name, param: shape[p].name })));
        }
        let (setup, values) = self.arrange(order, types.len());
        first.extend(setup);
        block(first, TExpr::new(TK::EnumLit(v as u32, values), ty, span))
    }

    // ------------------------------------------------------ foreign functions

    fn call_extern(&mut self, x: ExtId, mut args: Vec<CallArg<'a>>, span: Span) -> TExpr {
        let (def, module): (&'a ast::ExternDef, _) = (self.d.externs[x.ix()].def, self.d.externs[x.ix()].module);
        let name = def.name.name;
        let native = def.c.is_some();
        let runtime = def.c.as_ref().is_some_and(|c| c.starts_with("wr_"));
        let ok = match self.target {
            Target::Native => native,
            Target::Js => def.js.is_some(),
            Target::Wasm => def.js.is_some() || runtime,
        };
        if !ok {
            let (target, id) = match self.target {
                Target::Native => ("native programs", "program native"),
                Target::Js => ("the js target", "target js"),
                Target::Wasm => ("the wasm target", "target wasm"),
            };
            let mut d = Diag::error(
                span,
                format!("the extern function `{name}` has no implementation for {target}"),
                format!("fungsi luar `{name}` tidak punya implementasi untuk {id}"),
            )
            .note(def.name.span, "declared here", "dideklarasikan di sini");
            if self.target == Target::Native && def.js.is_some() {
                d = d.help(
                    "it needs JavaScript: use `wear serve` or `wear build --target web` for a page, `--target js` for a program without one",
                    "ia butuh JavaScript: pakai `wear serve` atau `wear build --target web` untuk halaman, `--target js` untuk program tanpa halaman",
                );
            }
            self.diag(d);
        }
        let shape = Shape::of(&def.params);
        let sig: Sig<'_, 'a> = &|s| s.signature_of(&name, &def.params, def.ret.as_ref());
        let mut first = vec![];
        let Some(slots) = self.match_args(&name, &shape, &mut args, &mut first, false, span, sig, Some(def.name.span)) else {
            return TExpr::error(span);
        };
        let mut types = vec![];
        for p in &def.params {
            let t = match &p.ty {
                Some(te) => self.lower_type_in(te, module, &[]),
                None => ERROR,
            };
            types.push(t);
        }
        let mut order = vec![];
        for (i, a) in args.iter().enumerate() {
            let Some(p) = slots.iter().position(|s| *s == Some(i)) else { continue };
            let x = self.av(&a.value, Some(types[p]));
            let x = self.require_value(x);
            order.push((p, self.coerce(x, types[p], &Why::Arg { func: name, param: shape[p].name })));
        }
        for (p, param) in def.params.iter().enumerate() {
            if let (None, Some(default)) = (slots[p], &param.default) {
                let why = Why::Arg { func: name, param: param.name.name };
                let t = types[p];
                order.push((p, self.in_module(module, vec![], |s| s.expr_to(default, t, &why))));
            }
        }
        let ret = match &def.ret {
            Some(te) => self.lower_ret_in(te, module, &[]),
            None => UNIT,
        };
        let (setup, values) = self.arrange(order, types.len());
        first.extend(setup);
        if values.iter().any(|v| self.may_run_code(v.ty, 0)) {
            self.after_call();
        }
        block(first, TExpr::new(TK::CallExtern(x, values), ret, span))
    }

    // ------------------------------------------------------------- builtins

    fn call_builtin(&mut self, b: Bi, name: &str, mut args: Vec<CallArg<'a>>, want: Option<Ty>, span: Span) -> TExpr {
        if let Some(a) = args.iter().find(|a| a.is_named_rest() && !matches!(b, Bi::Print | Bi::Eprint)) {
            let at = a.span();
            self.err(at, format!("`**` cannot give the arguments of `{name}`"), format!("`**` tidak bisa memberi argumen untuk `{name}`"));
            return TExpr::error(span);
        }
        if matches!(b, Bi::Print | Bi::Eprint) {
            return self.print(name, args, b == Bi::Eprint, span);
        }
        match b {
            Bi::DataReplace => return self.data_replace("replace", args, span),
            Bi::DataDict => return self.data_dict("asdict", args, span),
            Bi::DataTuple => return self.data_tuple(args, span),
            Bi::DataFields => return self.field_list(args, span),
            Bi::IsData => {
                self.one_object("is_dataclass", span);
                self.check_only(&args);
                return TExpr { ty: BOOL, ..TExpr::error(span) };
            }
            Bi::ClassBody => return self.class_body(args, span),
            Bi::Ask => return self.ask(args, span),
            Bi::Top => {
                let Some(x) = args.first().map(|a| self.av(&a.value, None)) else { return TExpr::error(span) };
                return self.as_top(x, span);
            }
            Bi::ClassOfAll => {
                let Some(x) = args.first().map(|a| self.av(&a.value, None)) else { return TExpr::error(span) };
                return self.class_of_all(x, span);
            }
            Bi::Clone | Bi::Parts | Bi::Refill => {
                let mut args = args.iter().map(|a| self.av(&a.value, None)).collect::<Vec<_>>().into_iter();
                let (Some(x), v) = (args.next(), args.next()) else { return TExpr::error(span) };
                return match (b, v) {
                    (Bi::Parts, Some(v)) => self.copy_parts(x, v, span),
                    (Bi::Refill, Some(v)) => self.refill(x, v, span),
                    _ => self.clone_object(x, span),
                };
            }
            Bi::Sendable | Bi::Send | Bi::Receive => {
                let mut args = args.iter().map(|a| self.av(&a.value, None)).collect::<Vec<_>>().into_iter();
                return match (b, args.next(), args.next()) {
                    (Bi::Sendable, Some(x), None) => self.check_sendable(x, span),
                    (Bi::Send, Some(x), Some(w)) => self.send(x, w, span),
                    (Bi::Receive, Some(r), None) => self.receive(r, want, span),
                    _ => TExpr::error(span),
                };
            }
            Bi::Ended | Bi::Handed | Bi::Step | Bi::Unstep => {
                let Some(x) = args.first().map(|a| self.av(&a.value, None)) else { return TExpr::error(span) };
                return match b {
                    Bi::Ended => self.coro_ended(x, span),
                    Bi::Handed => self.handed_over(x, span),
                    _ => self.step_or_value(x, span),
                };
            }
            Bi::EachPart => return self.each_part(args, span),
            Bi::Attrs(a) => return self.attrs_call(a, name, args, span),
            Bi::DictOf => return self.attrs_call(Attrs::Vars, "vars", args, span),
            Bi::OwnAttrs(a) => return self.own_attrs(a, args, false, span),
            Bi::OwnPut => return self.own_attrs(Attrs::Set, args, true, span),
            Bi::MoreOf => return self.more_of(args, span),
            _ => {}
        }
        if let (Bi::Int(IntKind::I64), 2) = (b, args.len()) {
            // `int("ff", 16)`
            if args[0].name.is_none() && args[1].name.is_none_or(|n| &*n.name == "base") {
                let base = args.pop().map_or(TExpr::error(span), |a| self.av(&a.value, Some(INT)));
                let text = self.av(&args[0].value, Some(STR));
                let text = self.needed(text, Use::Other("int() can't convert non-string with explicit base".into()));
                let text = if self.is_json(text.ty) { self.method_call_typed(text, "__digits", vec![], span) } else { text };
                if self.kind(text.ty) != TyK::Str && self.kind(text.ty) != TyK::Error {
                    let shown = self.show(text.ty);
                    self.err(
                        text.span,
                        format!("`{name}` with a base converts text, not a value of type `{shown}`"),
                        format!("`{name}` dengan basis mengubah teks, bukan nilai bertipe `{shown}`"),
                    );
                    return TExpr { ty: INT, ..TExpr::error(span) };
                }
                return self.prelude_call("__int_base", vec![text, base], span);
            }
        }
        if b == Bi::Str && args.len() > 1 && args.iter().skip(1).all(|a| a.name.is_none_or(|n| matches!(&*n.name, "encoding" | "errors"))) {
            // `str(data, "utf-8")`
            let data = self.av(&args[0].value, None);
            if self.find_method(data.ty, "decode", Some(args.len() - 1)).is_some() {
                return self.method_call(data, "decode", span, args.split_off(1), want, span);
            }
            args[0].value = Av::T(data);
        }
        // The names of the parameters, and how they are shown in a message behind the name of the function.
        let (params, shown): (&[(&str, bool)], &str) = match b {
            Bi::Str | Bi::Repr | Bi::Type | Bi::Bool | Bi::Int(_) | Bi::Float | Bi::F32 => (&[("x", false)], "(x)"),
            Bi::Range => {
                let as_text = std::mem::take(&mut self.cx().as_text) == Some(span);
                let n = args.len();
                if args.iter().any(|a| a.name.is_some()) || n == 0 || n > 3 {
                    self.check_only(&args);
                    self.diag(
                        Diag::error(
                            span,
                            format!("`{name}` takes 1 to 3 arguments, found {n}"),
                            format!("`{name}` menerima 1 sampai 3 argumen, ditemukan {n}"),
                        )
                        .help("the forms are `range(end)`, `range(start, end)`, `range(start, end, step)`", "bentuknya `range(akhir)`, `range(awal, akhir)`, `range(awal, akhir, langkah)`"),
                    );
                    return TExpr::error(span);
                }
                let mut bounds = vec![];
                for (i, a) in args.iter().enumerate() {
                    let x = self.av(&a.value, Some(INT));
                    let why = if i == 2 { Why::Step } else { Why::Arg { func: name.into(), param: "bound".into() } };
                    bounds.push(self.coerce(x, INT, &why));
                }
                if as_text {
                    // `print(range(3))` shows the range itself, as in Python.
                    if bounds.len() == 1 {
                        bounds.insert(0, int_lit(0, span));
                    }
                    let mut parts = vec![str_lit(&format!("{name}("), span)];
                    for (i, b) in bounds.into_iter().enumerate() {
                        parts.push(str_lit(if i == 0 { "" } else { ", " }, span));
                        parts.push(self.to_str(b));
                    }
                    parts.push(str_lit(")", span));
                    return TExpr::new(TK::Concat(parts), STR, span);
                }
                let mut src = self.range_iter(bounds, span);
                return self.collect_list(&mut src, span);
            }
            Bi::Args => (&[], "() -> list[str]"),
            Bi::Raises(_) => (&[], "() -> bool"),
            Bi::Exit => (&[("code", true)], "(code: int = 0)"),
            Bi::Panic | Bi::Stop(_) => (&[("message", false)], "(message: str)"),
            Bi::IsInstance => (&[("x", false), ("type", false)], "(x, type)"),
            Bi::Print | Bi::Eprint | Bi::DataReplace | Bi::DataDict | Bi::DataTuple | Bi::DataFields | Bi::IsData | Bi::HasAttr | Bi::Callable | Bi::Clone | Bi::Top | Bi::ClassOfAll | Bi::Parts | Bi::Refill | Bi::Ended | Bi::Handed | Bi::Step | Bi::Unstep | Bi::EachPart | Bi::Attrs(_) | Bi::DictOf | Bi::OwnAttrs(_) | Bi::OwnPut | Bi::MoreOf | Bi::ClassBody | Bi::Ask => (&[], ""),
            Bi::Sendable | Bi::Send | Bi::Receive => (&[], ""),
        };
        if args.is_empty() {
            // `str()`, `int()`, ... give the zero value.
            let zero = match b {
                Bi::Str => Some(str_lit("", span)),
                Bi::Int(k) => {
                    let ty = self.t.int(k);
                    Some(TExpr::new(TK::Int(0), ty, span))
                }
                Bi::Float => Some(TExpr::new(TK::Float(0.0), FLOAT, span)),
                Bi::F32 => Some(TExpr::new(TK::Float(0.0), F32, span)),
                Bi::Bool => Some(boolean(false, span)),
                _ => None,
            };
            if let Some(z) = zero {
                return z;
            }
        }
        let shape: Vec<Shape> = params.iter().map(|p| Shape::plain(p.0.into(), p.1)).collect();
        let mut first = vec![];
        let Some(slots) = self.match_args(name, &shape, &mut args, &mut first, false, span, &|_| if shown.is_empty() { String::new() } else { format!("{name}{shown}") }, None) else {
            return TExpr::error(span);
        };
        if !first.is_empty() {
            let r = self.call_builtin(b, name, args, want, span);
            return block(first, r);
        }
        let arg = slots.first().copied().flatten().map(|i| args[i].value.clone());
        match b {
            Bi::Args => {
                let ty = self.t.list(STR);
                builtin(Builtin::Args, vec![], ty, span)
            }
            Bi::Exit => {
                let code = match arg {
                    Some(a) => {
                        let x = self.av(&a, Some(INT));
                        let run = |x: TExpr| vec![TStmt { kind: TS::Expr(x), span }];
                        match self.t.get(x.ty) {
                            // `exit(main())` where `main` returns nothing
                            TyK::Unit | TyK::NoneT => block(run(x), int_lit(0, span)),
                            TyK::Str => {
                                let text = TExpr::new(TK::Print(vec![x, str_lit("\n", span)], true), UNIT, span);
                                block(run(text), int_lit(1, span))
                            }
                            _ => self.coerce(x, INT, &Why::Arg { func: name.into(), param: "code".into() }),
                        }
                    }
                    None => int_lit(0, span),
                };
                builtin(Builtin::Exit, vec![code], NEVER, span)
            }
            Bi::Panic => {
                let x = arg.map_or(TExpr::error(span), |a| self.av(&a, Some(STR)));
                let x = self.require_value(x);
                let x = self.to_str(x);
                builtin(Builtin::Panic, vec![x], NEVER, span)
            }
            Bi::Raises(kind) => TExpr::new(TK::Raises(kind), BOOL, span),
            Bi::Stop(kind) => {
                let x = arg.map_or(TExpr::error(span), |a| self.av(&a, Some(STR)));
                if let (Stop::Key, TK::Repr(key)) = (kind, &x.kind) {
                    self.note_key(key.ty);
                }
                TExpr::new(TK::Stop(kind, x.boxed()), NEVER, span)
            }
            _ => {
                let hint = match b {
                    Bi::Int(k) => Some(self.t.int(k)),
                    Bi::Float | Bi::F32 => Some(FLOAT),
                    _ => None,
                };
                // Only numbers profit from the hint: `u64(18446744073709551615)`.
                let hint = hint.filter(|_| matches!(&arg, Some(Av::E(e)) if matches!(e.kind, ExprKind::Int(_))));
                if let (Bi::Str, Some(Av::E(e))) = (b, &arg) {
                    self.cx().as_text = Some(e.span);
                }
                let source = if let (Bi::Str | Bi::Repr, Some(Av::E(e))) = (b, &arg) { Some(*e) } else { None };
                let x = arg.map_or(TExpr::error(span), |a| self.av(&a, hint));
                let mut x = self.require_value(x);
                if let Some(e) = source {
                    let list = x.ty;
                    x = self.view_text(e, x);
                    if x.ty != list {
                        return TExpr { span, ..x };
                    }
                }
                let _ = want;
                match b {
                    Bi::Str => {
                        let run = self.may_run_code(x.ty, 0);
                        let r = self.to_str(x);
                        if run {
                            self.after_call();
                        }
                        TExpr { span, ..r }
                    }
                    Bi::Repr => {
                        let ty = self.concrete(x.ty);
                        self.need(Op::Repr, ty, span);
                        if self.may_run_code(ty, 0) {
                            self.after_call();
                        }
                        TExpr::new(TK::Repr(x.boxed()), STR, span)
                    }
                    Bi::Type => self.type_text(x, span),
                    Bi::Bool => {
                        let r = self.truthy(x);
                        TExpr { span, ..r }
                    }
                    _ => self.convert(b, name, x, span),
                }
            }
        }
    }

    /// `int(x)`, `u8(x)`, `float(x)`
    pub(super) fn convert(&mut self, b: Bi, name: &str, x: TExpr, span: Span) -> TExpr {
        let kinds = if matches!(b, Bi::Int(_)) { "a string, a bytes-like object or a real number" } else { "a string or a real number" };
        let x = self.needed(x, Use::Other(format!("{name}() argument must be {kinds}, not 'NoneType'")));
        let to = match b {
            Bi::Int(k) => self.t.int(k),
            Bi::F32 => F32,
            _ => FLOAT,
        };
        if let TK::Int(v) = x.kind {
            return match b {
                Bi::Int(k) => TExpr::new(TK::Int(wrap(v, k)), to, span),
                _ => TExpr::new(TK::Float(v as f64), to, span),
            };
        }
        let ty = self.concrete(x.ty);
        let whole = matches!(b, Bi::Int(_));
        match self.t.get(ty) {
            TyK::Error => TExpr { ty: to, ..x },
            TyK::Int(_) | TyK::Float(_) | TyK::Bool => {
                if ty == to {
                    return TExpr { span, ..x };
                }
                self.cast(TExpr { ty, ..x }, to)
            }
            TyK::Str => {
                // Text that is not a number raises ValueError with the text of Python.
                let base = if whole { INT } else { FLOAT };
                let (st, s) = self.temp("s", x);
                let opt = self.t.optional(base);
                let op = if whole { Builtin::StrParseInt } else { Builtin::StrParseFloat };
                let (st2, r) = self.temp("n", builtin(op, vec![s.clone()], opt, span));
                self.need(Op::Repr, STR, span);
                let text = if whole { "invalid literal for int() with base 10: " } else { "could not convert string to float: " };
                let msg = TExpr::new(TK::Concat(vec![str_lit(text, span), TExpr::new(TK::Repr(s.boxed()), STR, span)]), STR, span);
                let error = self.construct_std("ValueError", vec![msg], span);
                let raise = TStmt { kind: TS::Raise(error), span };
                let test = TStmt { kind: TS::If(is_none(r.clone()), vec![raise], vec![]), span };
                let v = unwrap(r, base, false);
                let v = if base == to { v } else { self.cast(v, to) };
                block(vec![st, st2, test], v)
            }
            TyK::Nom(..) if self.find_method(ty, if whole { "__int__" } else { "__float__" }, None).is_some() => {
                let base = if whole { INT } else { FLOAT };
                let r = self.method_call_typed(x, if whole { "__int__" } else { "__float__" }, vec![], span);
                let r = self.coerce(r, base, &Why::Value);
                if base == to { r } else { self.cast(r, to) }
            }
            TyK::Nom(..) if whole && self.find_method(ty, "__index__", Some(0)).is_some() => {
                let r = self.method_call_typed(x, "__index__", vec![], span);
                self.coerce(r, to, &Why::Value)
            }
            TyK::Nom(d, _) if whole && self.d.ty(d).kind == TypeKind::Enum && self.d.ty(d).variants.iter().all(|v| v.fields.is_empty()) => {
                let tag = TExpr::new(TK::EnumTag(x.boxed()), INT, span);
                if to == INT { tag } else { self.cast(tag, to) }
            }
            TyK::Var(_) => {
                self.unknown_type(&x);
                TExpr::error(span)
            }
            TyK::Never => self.coerce(x, to, &Why::Value),
            k => {
                let shown = self.show(ty);
                let d = Diag::error(
                    x.span,
                    format!("`{name}()` cannot convert `{shown}`"),
                    format!("`{name}()` tidak bisa mengubah `{shown}`"),
                );
                if matches!(k, TyK::Optional(_)) {
                    self.diag(d.help("the value may be none: use `x ?? 0` or `x!`", "nilainya mungkin kosong: pakai `x ?? 0` atau `x!`"));
                    return TExpr::error(span);
                }
                let wanted = if whole { "a string, a bytes-like object or a real number" } else { "a string or a real number" };
                let text = format!("{name}() argument must be {wanted}, not '{}'", self.python_name(ty));
                let r = self.mistake_with(vec![x], Raised::Type, text, d, span);
                self.mistake_as(r, to)
            }
        }
    }

    /// This is what `print` calls when it may be redirected.
    fn writes_out(&self) -> bool {
        matches!(self.insts[self.cxr().inst.ix()].kind, InstKind::Fn(f) if self.d.func(f).is_std && &**self.d.func(f).name() == "__put_out")
    }

    fn print(&mut self, name: &str, mut args: Vec<CallArg<'a>>, stderr: bool, span: Span) -> TExpr {
        let (mut sep, mut end) = (str_lit(" ", span), str_lit("\n", span));
        let mut parts = vec![];
        let mut setup = vec![];
        let mut run = false;
        let (mut file, mut flush) = (None, None);
        let star = args.iter().any(|a| matches!(a.value, Av::Rest(..)));
        if star && args.iter().any(|a| matches!(a.value, Av::E(e) if a.name.is_some() && !inert(e))) {
            // `print(*xs, total(), sep=line())`
            args = args.into_iter().map(|a| if a.name.is_none() { self.evaluated(a, &mut setup) } else { a }).collect();
        }
        let mut values: Vec<Option<TExpr>> = vec![];
        for a in args.iter().filter(|a| a.name.is_none() && !star) {
            if let Av::E(e) = &a.value {
                self.cx().as_text = Some(e.span);
            }
            let x = self.av(&a.value, None);
            let x = if let Av::E(e) = &a.value { self.view_text(e, x) } else { x };
            values.push(Some(self.require_value(x)));
        }
        // The texts are made when all values are there: `print(xs, xs.pop())` shows the shorter list.
        let last = values.iter().rposition(|x| x.as_ref().is_some_and(|x| self.acts(x) != Acts::No)).unwrap_or(0);
        if (0..last).any(|i| values[i].as_ref().is_some_and(|x| !self.is_fixed_text(x.ty))) {
            for v in &mut values[..=last] {
                let Some(x) = v.take() else { continue };
                *v = Some(if x.is_literal() || matches!(self.t.kind_ref(x.ty), TyK::Error | TyK::Never) {
                    x
                } else {
                    let (st, r) = self.temp("p", x);
                    setup.push(st);
                    r
                });
            }
        }
        let mut values = values.into_iter().flatten();
        for a in &args {
            match a.name {
                None if star => {}
                None => {
                    let Some(x) = values.next() else { continue };
                    let ty = self.concrete(x.ty);
                    run |= self.may_run_code(ty, 0);
                    let x = match self.t.get(ty) {
                        TyK::Int(_) | TyK::Float(_) | TyK::Bool | TyK::Error => TExpr { ty, ..x },
                        TyK::Never => {
                            self.err(x.span, "this expression never gives a value", "ekspresi ini tidak pernah menghasilkan nilai");
                            TExpr::error(x.span)
                        }
                        _ => self.to_str(x),
                    };
                    parts.push(x);
                }
                // `print(*args, **options)`
                Some(n) if is_named_rest(n) => {
                    let Av::T(d) = &a.value else { continue };
                    let TyK::Dict(_, v) = self.kind(d.ty) else { continue };
                    let names = if self.kind(v) == TyK::Str { vec!["sep", "end"] } else { vec![] };
                    for n in &names {
                        let old = if *n == "sep" { &mut sep } else { &mut end };
                        let old = std::mem::replace(old, nothing(span));
                        let x = self.prelude_call("__option", vec![d.clone(), str_lit(n, span), old], span);
                        if *n == "sep" { sep = x } else { end = x }
                    }
                    self.names_in(d.clone(), name, names, &mut setup, span);
                }
                Some(n) if matches!(&*n.name, "sep" | "end") => {
                    let x = self.av(&a.value, Some(STR));
                    let x = self.coerce(x, STR, &Why::Arg { func: name.into(), param: n.name });
                    if &*n.name == "sep" { sep = x } else { end = x }
                }
                Some(n) if !stderr && &*n.name == "file" => {
                    let x = self.av(&a.value, None);
                    if *self.t.kind_ref(x.ty) != TyK::NoneT {
                        let (ss, x) = self.hoist(x, "file");
                        setup.extend(ss);
                        file = Some(x);
                    } else if !x.is_simple() {
                        setup.push(TStmt { kind: TS::Expr(x), span });
                    }
                }
                Some(n) if &*n.name == "flush" => {
                    let x = self.av(&a.value, Some(BOOL));
                    let x = self.coerce(x, BOOL, &Why::Arg { func: name.into(), param: n.name });
                    let (ss, x) = self.hoist(x, "flush");
                    setup.extend(ss);
                    flush = Some(x);
                }
                Some(n) => {
                    if let Av::E(e) = a.value {
                        self.expr(e, None);
                    }
                    self.err(
                        n.span,
                        format!("`{name}` has no parameter `{}`", n.name),
                        format!("`{name}` tidak punya parameter `{}`", n.name),
                    );
                }
            }
        }
        if star {
            let plain = args.into_iter().filter(|a| a.name.is_none()).collect();
            let (ss, s) = self.hoist(sep, "sep");
            setup.extend(ss);
            sep = str_lit("", span);
            parts.push(self.print_star(plain, s, span));
            run = true;
        }
        if run {
            self.after_call();
        }
        // Nothing may be written before every argument has been evaluated.
        let literal_ends = sep.is_literal() && end.is_literal();
        if parts.iter().skip(1).any(|p| !is_pure(p)) || !literal_ends {
            for x in parts.iter_mut().chain([&mut sep, &mut end]) {
                if !x.is_literal() {
                    let (st, r) = self.temp("p", std::mem::replace(x, nothing(span)));
                    setup.push(st);
                    *x = r;
                }
            }
        }
        let mut out: Vec<TExpr> = vec![];
        let mut add = |x: TExpr| {
            // Neighbouring literal texts become one part.
            if let TK::Str(s) = &x.kind {
                if s.is_empty() {
                    return;
                }
                if let Some(TExpr { kind: TK::Str(old), .. }) = out.last_mut() {
                    *old = format!("{old}{s}").into();
                    return;
                }
            }
            out.push(x);
        };
        for (i, p) in parts.into_iter().enumerate() {
            if i > 0 {
                add(sep.clone());
            }
            match p.kind {
                TK::Concat(xs) if xs.iter().filter(|x| !x.is_literal()).skip(1).all(is_pure) => xs.into_iter().for_each(&mut add),
                _ => add(p),
            }
        }
        add(end);
        let p = match file.clone() {
            // `contextlib.redirect_stdout`
            None if !stderr && self.loaded.redirects && !self.writes_out() => {
                let parts = out.into_iter().map(|x| if *self.t.kind_ref(x.ty) == TyK::Str { x } else { self.to_str(x) }).collect();
                let text = TExpr::new(TK::Concat(parts), STR, span);
                self.prelude_call("__put", vec![text], span)
            }
            None => TExpr::new(TK::Print(out, stderr), UNIT, span),
            // Everything that has a method `write` can be the file.
            Some(file) => {
                let parts = out.into_iter().map(|x| if *self.t.kind_ref(x.ty) == TyK::Str { x } else { self.to_str(x) }).collect();
                let text = TExpr::new(TK::Concat(parts), STR, span);
                let x = self.method_call_typed(file, "write", vec![text], span);
                setup.push(TStmt { kind: TS::Expr(x), span });
                nothing(span)
            }
        };
        let Some(cond) = flush else { return block(setup, p) };
        setup.push(TStmt { kind: TS::Expr(p), span });
        let x = match file {
            None => builtin(Builtin::Sleep, vec![TExpr::new(TK::Float(0.0), FLOAT, span)], UNIT, span),
            Some(file) => self.method_call_typed(file, "flush", vec![], span),
        };
        setup.push(TStmt { kind: TS::If(cond, vec![TStmt { kind: TS::Expr(x), span }], vec![]), span });
        block(setup, nothing(span))
    }

    // ----------------------------------------------------------- intrinsics

    /// `__str_find(...)`: operations of the IR, for library code.
    fn intrinsic(&mut self, name: &str, args: Vec<CallArg<'a>>, span: Span, at: Span) -> TExpr {
        if name == "__cast" && args.len() == 2 {
            let ty = match args[1].value {
                Av::E(e) => self.expr_type(e),
                _ => None,
            };
            let x = self.av(&args[0].value, None);
            let from = self.concrete(x.ty);
            return match ty {
                Some(to) => self.cast(TExpr { ty: from, ..x }, to),
                None => TExpr::error(span),
            };
        }
        if name == "__index_unchecked" && args.len() == 2 {
            let xs = self.av(&args[0].value, None);
            let i = self.av(&args[1].value, Some(INT));
            let i = self.coerce(i, INT, &Why::Index);
            return match self.t.get(xs.ty) {
                TyK::List(t) => TExpr::new(TK::Index(xs.boxed(), i.boxed(), true), t, span),
                _ => {
                    self.err(xs.span, "a list is expected here", "di sini harus sebuah list");
                    TExpr::error(span)
                }
            };
        }
        let Some(info) = INTRINSICS.iter().find(|i| i.1 == &name[2..]) else {
            self.check_only(&args);
            return self.unknown_name(name, at, true);
        };
        let (op, _, params, ret) = *info;
        if params.contains('*') || params.chars().filter(|c| *c != '?').count() != args.len() {
            self.err(span, format!("wrong number of arguments for `{name}`"), format!("jumlah argumen `{name}` salah"));
            return TExpr::error(span);
        }
        // Element types: T, K, V.
        let mut vars: HashMap<char, Ty> = HashMap::default();
        let mut out = vec![];
        for (c, a) in params.chars().zip(&args) {
            let want = self.code_type(c, &mut vars);
            let x = self.av(&a.value, want);
            let ty = self.concrete(x.ty);
            let good = |ok: bool| ok.then_some(());
            let checked = match c {
                'n' => good(matches!(self.t.kind_ref(ty), TyK::Int(_) | TyK::Bool)),
                'x' => good(matches!(self.t.kind_ref(ty), TyK::Float(_))),
                'R' => good(true),
                'F' => good(matches!(self.t.kind_ref(ty), TyK::Func(..))),
                'C' => good(self.is_class(ty)),
                'W' => good(true),
                _ => None,
            };
            let x = match (checked, want) {
                (Some(()), _) => TExpr { ty, ..x },
                (None, Some(t)) => self.coerce(x, t, &Why::Arg { func: name.into(), param: c.to_string().into() }),
                (None, None) => {
                    let shown = self.show(ty);
                    self.err(a.span(), format!("`{name}` does not accept `{shown}`"), format!("`{name}` tidak menerima `{shown}`"));
                    TExpr::error(span)
                }
            };
            out.push(x);
        }
        let mut codes = ret.chars();
        let r = match codes.next() {
            Some('-') | None => UNIT,
            Some('!') => NEVER,
            Some(c) => {
                let t = self.code_type(c, &mut vars).unwrap_or(ERROR);
                if codes.next() == Some('?') { self.t.optional(t) } else { t }
            }
        };
        if matches!(op, Builtin::DictHas | Builtin::DictGet | Builtin::DictRemove | Builtin::SetAdd | Builtin::SetHas | Builtin::SetRemove) {
            if let Some(k) = vars.get(if params.starts_with('D') { &'K' } else { &'T' }).copied() {
                self.needs.push((Op::Hash, k, span));
            }
        }
        builtin(op, out, r, span)
    }

    fn code_type(&mut self, c: char, vars: &mut HashMap<char, Ty>) -> Option<Ty> {
        let mut var = |s: &mut Self, c: char| *vars.entry(c).or_insert_with(|| s.t.fresh());
        Some(match c {
            's' => STR,
            'i' => INT,
            'f' => FLOAT,
            'b' => BOOL,
            'T' | 'K' | 'V' => var(self, c),
            'L' => {
                let t = var(self, 'T');
                self.t.list(t)
            }
            'S' => {
                let t = var(self, 'T');
                self.t.set(t)
            }
            'D' => {
                let (k, v) = (var(self, 'K'), var(self, 'V'));
                self.t.dict(k, v)
            }
            'Z' => self.t.list(STR),
            'B' => {
                let byte = self.t.int(IntKind::U8);
                self.t.list(byte)
            }
            _ => return None,
        })
    }

    /// `a <op> b` on numbers whose types agree already.
    pub fn arith(&mut self, op: BinOp, a: TExpr, b: TExpr) -> TExpr {
        binary(op, a, b)
    }
}

/// Two default values that are surely the same.
pub fn same_literal(a: &Expr, b: &Expr) -> bool {
    match (&a.kind, &b.kind) {
        (ExprKind::Int(x), ExprKind::Int(y)) => x == y,
        (ExprKind::Float(x), ExprKind::Float(y)) => x == y,
        (ExprKind::Str(x), ExprKind::Str(y)) => x == y,
        (ExprKind::Name(x), ExprKind::Name(y)) => x == y,
        (ExprKind::Bool(x), ExprKind::Bool(y)) => x == y,
        (ExprKind::None, ExprKind::None) => true,
        (ExprKind::Unary(x, a), ExprKind::Unary(y, b)) => x == y && same_literal(a, b),
        (ExprKind::Attr { obj: a, name: x, .. }, ExprKind::Attr { obj: b, name: y, .. }) => x.name == y.name && same_literal(a, b),
        (ExprKind::List(x), ExprKind::List(y)) | (ExprKind::Tuple(x), ExprKind::Tuple(y)) => x.len() == y.len() && x.iter().zip(y).all(|(a, b)| same_literal(a, b)),
        (ExprKind::Dict(x), ExprKind::Dict(y)) => x.is_empty() && y.is_empty(),
        _ => false,
    }
}

/// The variable with the name of the function that the local function `f` stands for, see `Checker::wrapped_text`.
pub fn wrapped_text(f: &ast::FuncDef) -> Name {
    format!("{}.name", f.name.name).into()
}

/// The variable with the default value of a parameter of a local function.
pub fn default_name(f: &ast::FuncDef, p: &ast::Param) -> Name {
    format!("{}.{}", f.name.name, p.name.name).into()
}

/// Wraps a number to an int kind.
pub fn wrap(v: i128, k: IntKind) -> i128 {
    let size = 1i128 << k.bits();
    let v = v.rem_euclid(size);
    if v > k.max() { v - size } else { v }
}

/// `super()`
pub fn is_super(e: &Expr) -> bool {
    matches!(&e.kind, ExprKind::Call { callee, args } if args.is_empty() && matches!(&callee.kind, ExprKind::Name(n) if &**n == "super"))
}

/// `object(self)`, which stands for the object without its `__setattr__`, see `decorate::set_attributes`
pub fn without_object(e: &Expr) -> Option<&Expr> {
    match &e.kind {
        ExprKind::Call { callee, args } if matches!(&callee.kind, ExprKind::Name(n) if &**n == "object") && args.len() == 1 => Some(&args[0].value),
        _ => None,
    }
}

/// `*args` or `**options` without a type
pub(super) fn any_values(p: &ast::Param) -> bool {
    (p.star || p.rest) && matches!(&p.ty, Some(TypeExpr { kind: TypeExprKind::Name { args, .. }, .. }) if args.is_empty())
}

/// The type of the parameter is a `T` of the class or function, not a list or set of the library.
fn is_element(p: &ast::Param, generics: &[(Name, Ty)]) -> bool {
    let name = p.ty.as_ref().and_then(|t| match &t.kind {
        TypeExprKind::Name { path, args } if args.is_empty() => path.first(),
        _ => None,
    });
    name.is_some_and(|n| generics.iter().any(|g| g.0 == n.name))
}

/// No calls, no panics: nobody can tell when it is evaluated.
pub fn is_pure(e: &TExpr) -> bool {
    match &e.kind {
        TK::Int(_) | TK::Float(_) | TK::Bool(_) | TK::Str(_) | TK::None | TK::Zero | TK::Var(_) | TK::Func(_) | TK::Global(_) => true,
        TK::Some(a) | TK::Upcast(a) | TK::Downcast(a) | TK::Cast(a) | TK::Unwrap(a, false) | TK::Field(a, _) | TK::TupleField(a, _) => is_pure(a),
        TK::ToStr(a) => matches!(a.ty, INT | FLOAT | BOOL) && is_pure(a),
        TK::Concat(xs) => xs.iter().all(is_pure),
        TK::EnumTag(a) | TK::EnumField(a, _, _) | TK::IsNone(a) | TK::IsInstance(a, _) => is_pure(a),
        TK::Binary(op, a, b) => (op.is_comparison() || matches!(op, BinOp::Div | BinOp::BitAnd | BinOp::BitOr | BinOp::BitXor)) && is_pure(a) && is_pure(b),
        TK::And(a, b) | TK::Or(a, b) => is_pure(a) && is_pure(b),
        TK::Cond(a, b, c) => is_pure(a) && is_pure(b) && is_pure(c),
        _ => false,
    }
}
