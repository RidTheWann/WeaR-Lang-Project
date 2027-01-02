//! `Json`, the type whose values are of any kind, as Python's all are: where a plain type is needed
//! the value inside is taken, and the running program checks that it is one.

use super::calls::Av;
use super::exprs::*;
use super::iter::{IterSrc, Src};
use super::widen::MAX_PASSES;
use super::things::Unfit;
use super::*;
use wear_ir::Builtin;
use wear_syntax::ast::{BinOp, Expr, ExprKind};

impl<'a> Checker<'a> {
    fn json_decl(&self) -> Option<DeclId> {
        self.d.json.iter().copied().flatten().next()
    }

    pub(super) fn json_type(&mut self) -> Option<Ty> {
        let d = self.json_decl()?;
        Some(self.t.mk(TyK::Nom(d, Rc::from([]))))
    }

    pub(super) fn is_json(&self, t: Ty) -> bool {
        matches!(self.t.kind_ref(t), TyK::Nom(d, _) if Some(*d) == self.json_decl())
    }

    /// `fn(int) -> Json`, `dict[str, Json]`
    pub(super) fn mentions_json(&self, t: Ty) -> bool {
        let mut all = vec![];
        self.t.decls(t, &mut all);
        self.json_decl().is_some_and(|d| all.contains(&d.0))
    }

    /// A `Json`, or a list, set or dict of them.
    pub(super) fn holds_json(&self, t: Ty) -> bool {
        match self.t.get(t) {
            TyK::List(t) | TyK::Set(t) | TyK::Dict(_, t) => self.is_json(t),
            _ => self.is_json(t),
        }
    }

    /// What a `Json` holds as it is: numbers, bool, str, none, and lists, tuples and dicts of them.
    pub(super) fn is_data(&self, t: Ty) -> bool {
        match self.t.get(t) {
            TyK::Int(_) | TyK::Float(_) | TyK::Bool | TyK::Str | TyK::NoneT | TyK::Var(_) => true,
            TyK::Optional(t) | TyK::List(t) => self.is_data(t),
            TyK::Tuple(ts) => ts.iter().all(|t| self.is_data(*t)),
            // Numbers as keys would become texts.
            TyK::Dict(k, v) => (*self.t.kind_ref(k) == TyK::Str || self.t.open_var(k).is_some() && !self.t.open_lit(k)) && self.is_data(v),
            TyK::Nom(..) => self.is_json(t) || self.long_tuple(t).is_some_and(|t| self.is_data(t)),
            _ => false,
        }
    }

    /// `emit("login", {"user": "ana"})` and `emit("buy", {"user": "bo", "price": 2.5})`: notes that the parameter gets
    /// dicts or lists of plain values here, and of a `Json` there.
    pub(super) fn note_kind(&mut self, param: Span, t: Ty) {
        let (TyK::Dict(_, item) | TyK::List(item)) = self.t.get(t) else { return };
        let (any, plain) = (self.is_json(item), self.is_data(t));
        if any || plain {
            let known = self.kinds.entry(param).or_default();
            *known = (known.0 || !any, known.1 || any);
        }
    }

    /// Two containers do not go together because only one has elements of any kind: then all calls of such
    /// functions get elements of any kind.
    pub(super) fn same_kinds(&mut self, a: Ty, b: Ty) {
        let item = |s: &Self, t: Ty| match s.t.get(t) {
            TyK::Dict(_, t) | TyK::List(t) => Some(t),
            _ => None,
        };
        let (Some(x), Some(y)) = (item(self, a), item(self, b)) else { return };
        if self.is_json(x) == self.is_json(y) || !self.is_data(x) || !self.is_data(y) || self.pass > MAX_PASSES {
            return;
        }
        let both = self.kinds.iter().filter(|k| *k.1 == (true, true)).map(|k| *k.0);
        let before = self.any_kind.len();
        self.any_kind.extend(both);
        self.start_again |= self.any_kind.len() > before;
    }

    /// The type that a dict or list of plain values needs for such a parameter.
    pub(super) fn any_values(&mut self, t: Ty) -> Option<Ty> {
        let json = self.json_type()?;
        match self.t.get(t) {
            TyK::Dict(_, v) if self.is_data(t) && !self.is_json(v) => Some(self.t.dict(STR, json)),
            TyK::List(v) if self.is_data(t) && !self.is_json(v) => Some(self.t.list(json)),
            _ => None,
        }
    }

    /// The type of a literal for such a parameter.
    pub(super) fn any_values_of(&mut self, v: &Av<'a>) -> Option<Ty> {
        let json = self.json_type()?;
        match v {
            Av::E(Expr { kind: ExprKind::Dict(_) | ExprKind::DictComp { .. }, .. }) => Some(self.t.dict(STR, json)),
            Av::E(Expr { kind: ExprKind::List(_) | ExprKind::ListComp { .. }, .. }) => Some(self.t.list(json)),
            _ => None,
        }
    }

    /// Elements of this type can become a `Json` when another value is added later. Int literals have a variable of their own.
    pub(super) fn may_mix(&self, t: Ty) -> bool {
        let mut vars = vec![];
        self.t.free_vars(t, &mut vars);
        let known = vars.iter().all(|v| !self.t.vars[*v as usize].origins.is_empty());
        !self.cxr().env.is_std && self.t.root(t).is_none() && known && !self.is_json(t) && self.can_be_any(t)
    }

    /// `row["n"] = int(row["n"])`: if the rows are those of a `csv.DictReader`, they have to hold any plain value.
    pub(super) fn want_cells(&mut self) {
        let csv = self.loaded.mods.iter().position(|m| m.is_std && m.name == "csv" && !m.mixes);
        self.wants_mix.extend(csv.map(|m| ModId(m as u32)));
    }

    /// A `list[Json]` or `dict[str, Json]` gets into a `Json` as it is, others are copied.
    pub(super) fn json_variant(&self, from: Ty, to: Ty) -> Option<u32> {
        let name = match self.t.get(from) {
            TyK::List(t) if self.is_json(t) => "List",
            TyK::Dict(k, t) if self.is_json(t) && *self.t.kind_ref(k) == TyK::Str => "Object",
            _ => return None,
        };
        let d = self.json_decl().filter(|_| self.is_json(to))?;
        self.d.ty(d).variants.iter().position(|v| &*v.name.name == name).map(|i| i as u32)
    }

    /// The type for values of the types `a` and `b`, which have nothing else in common, at `span`.
    pub(super) fn mixed(&mut self, a: Ty, b: Ty, span: Span) -> Option<Ty> {
        // `next(it, "none")`: for the library the module that calls it counts.
        let mut m = self.cxr().env.module;
        let is_std = self.is_std_mod(m);
        let mut at = span;
        let mut inst = Some(self.cxr().inst);
        while self.is_std_mod(m) {
            let Some(i) = inst.map(|i| &self.insts[i.ix()]) else { return self.mixed_type() };
            (at, inst) = (i.at, i.parent);
            m = match inst.map(|p| &self.insts[p.ix()].kind) {
                Some(InstKind::Fn(f)) => self.d.func(*f).module,
                Some(InstKind::Module(m)) => *m,
                _ => m,
            };
        }
        self.mixed_in(m, is_std, a, b, at, span)
    }

    /// `mixed` for a place in the module `m`, or, if `is_std`, in the library that `m` calls.
    fn mixed_in(&mut self, m: ModId, is_std: bool, a: Ty, b: Ty, at: Span, span: Span) -> Option<Ty> {
        let module = &self.loaded.mods[m.0 as usize];
        let (mixes, silent) = (module.mixes, module.says_mixed);
        let json = if is_std && !mixes { self.mixed_type() } else { self.json_type().filter(|_| self.d.json[m.0 as usize].is_some()) };
        if is_std && json.is_some() && !mixes {
            return json;
        }
        let results = |s: &mut Self| match (s.t.get(a), s.t.get(b)) {
            (TyK::Func(x, r), TyK::Func(y, q)) if x.len() == y.len() => Some((x, y, r, q)),
            _ => None,
        };
        if let Some((x, y, r, q)) = results(self) {
            let r = self.mixed(r, q, span).filter(|_| x.iter().zip(y.iter()).all(|(p, q)| self.t.unify(*p, *q)))?;
            return Some(self.t.func(x.to_vec(), r));
        }
        if let (TyK::Tuple(x), TyK::Tuple(y)) = (self.t.get(a), self.t.get(b)) {
            // `return False, "empty"` and `return True, 5`: only the second value is of any kind.
            if x.len() == y.len() {
                let parts: Option<Vec<Ty>> = x.iter().zip(y.iter()).map(|(p, q)| self.join_parts(*p, *q, span)).collect();
                return Some(self.t.tuple(parts?));
            }
        }
        // `(max, (3, 9))` and `(len, ("abc",))`: rows of any length.
        let row = |s: &Self, t: Ty| match s.t.get(t) {
            TyK::Tuple(ts) if !ts.is_empty() => Some(ts.to_vec()),
            _ => s.long_tuple(t).map(|t| vec![t]),
        };
        if let (Some(x), Some(y)) = (row(self, a), row(self, b)) {
            let mut parts = x.into_iter().chain(y);
            let first = parts.next()?;
            let elem = parts.try_fold(first, |a, b| self.join_parts(a, b, span))?;
            return self.long_type(elem);
        }
        if json.is_some() && !mixes {
            return json;
        }
        if !self.can_be_any(a) || !self.can_be_any(b) || self.waits_for_base(a, b) {
            return None;
        }
        if self.strict && !silent {
            return None;
        }
        if json.is_none() {
            self.wants_mix.insert(m);
            return None;
        }
        if silent {
            return json;
        }
        // `{}` whose keys are not known yet is a `dict`.
        let (a, b) = [a, b].map(|t| self.show(t).replace("[?, ?]", "").replace("[?]", "")).into();
        self.mixtures.entry(at).or_insert_with(|| {
            Diag::warning(
                at,
                format!("values of several types meet here (`{a}` and `{b}`): they get the type `Json`, and mistakes with them show only when the program runs"),
                format!("nilai beberapa tipe bertemu di sini (`{a}` dan `{b}`): tipenya menjadi `Json`, dan kesalahan dengannya baru terlihat saat program berjalan"),
            )
            .help(
                "with a type such as `xs: list[int]` this is an error; for a fixed set of names a dataclass is faster",
                "dengan tipe seperti `xs: list[int]` ini menjadi kesalahan; untuk kumpulan nama yang tetap, dataclass lebih cepat",
            )
        });
        json
    }

    /// `def parse(self, text)` gives an `int` in one class and a `str` in another.
    pub(super) fn mixed_results(&mut self, a: Ty, b: Ty, over: InstId) -> Option<Ty> {
        let InstKind::Fn(f) = self.insts[over.ix()].kind else { return None };
        let f = self.d.func(f);
        let (m, span) = (f.module, f.def.name.span);
        if self.is_std_mod(m) || f.def.ret.is_some() || !self.can_be_any(a) || !self.can_be_any(b) {
            return None;
        }
        self.mixed_in(m, false, a, b, span, span)
    }

    /// The type for two parts of a literal. None among values of several types is a `Json`, not an optional one.
    pub(super) fn join_parts(&mut self, a: Ty, b: Ty, span: Span) -> Option<Ty> {
        for (x, y) in [(a, b), (b, a)] {
            if self.is_json(x) && *self.t.kind_ref(y) == TyK::NoneT {
                return Some(x);
            }
        }
        if self.same_record(a, b) {
            return Some(a);
        }
        self.join_types(a, b).or_else(|| self.mixed(a, b, span))
    }

    /// The method that takes a value of a plain type out of a `Json`.
    fn plain_reader(&self, to: Ty) -> Option<&'static str> {
        Some(match self.t.kind_ref(to) {
            TyK::Str => "__as_str",
            TyK::Int(_) => "__as_int",
            TyK::Float(_) => "__as_float",
            TyK::Bool => "__as_bool",
            _ => return None,
        })
    }

    /// `name: str = j["name"]`. `Err`: `e` is no `Json`, or `to` is not a plain type. Lists and dicts stay as they
    /// are: a list of another type would be a copy, and changes to it would be lost.
    pub(super) fn from_json(&mut self, e: TExpr, to: Ty) -> Result<TExpr, TExpr> {
        let span = e.span;
        let optional = |s: &Self, t: Ty| match s.t.get(t) {
            TyK::Optional(t) => Some(t),
            _ => None,
        };
        if let Some(inner) = optional(self, e.ty).filter(|t| self.is_json(*t)) {
            // `note: str? = j.get("note")`
            if optional(self, to).and_then(|t| self.plain_reader(t)).is_none() {
                return Err(e);
            }
            let (s, o) = self.temp("j", e);
            let x = self.from_json(unwrap(o.clone(), inner, false), to)?;
            let none = TExpr::new(TK::None, to, span);
            return Ok(block(vec![s], TExpr::new(TK::Cond(is_none(o).boxed(), none.boxed(), x.boxed()), to, span)));
        }
        if !self.is_json(e.ty) {
            return if self.is_new(&e) { self.json_elements(e, to, false) } else { Err(e) };
        }
        if let Some(inner) = optional(self, to) {
            if self.plain_reader(inner).is_none() && !self.reads_thing(inner) {
                return Err(e);
            }
            let (s, j) = self.temp("j", e);
            let null = self.method_call_typed(j.clone(), "is_null", vec![], span);
            let x = self.from_json(j, inner)?;
            let none = TExpr::new(TK::None, to, span);
            let some = TExpr::new(TK::Some(x.boxed()), to, span);
            return Ok(block(vec![s], TExpr::new(TK::Cond(null.boxed(), none.boxed(), some.boxed()), to, span)));
        }
        if self.t.open_var(to).is_some() && !self.t.open_lit(to) {
            return Err(e);
        }
        // `total = 0` and later `total += j["price"]`: the 0 has to be a `Json`, too.
        if self.t.dynamic_literal(to) {
            let ty = self.concrete(to);
            return Ok(TExpr { ty, ..TExpr::new(TK::Zero, ty, span) });
        }
        if self.reads_thing(to) {
            if let TyK::Func(..) = self.t.get(to) {
                return Ok(self.called_object(e, to, span));
            }
            if let Some(reader) = self.iter_elem(to).and_then(|t| self.plain_reader(t)) {
                // The value may be a generator of another type, or a list.
                return Ok(self.method_call_typed(e, &reader.replace("__as_", "__walk_"), vec![], span));
            }
            let shown = self.show(to);
            // `Decimal("1.5") + j` with an int in `j`
            if self.takes_int(to) {
                let (s, j) = self.temp("j", e);
                let whole = self.method_call_typed(j.clone(), "__has_kind", vec![str_lit("int", span)], span);
                let n = self.method_call_typed(j.clone(), "__as_int", vec![], span);
                let n = self.try_coerce(n, to)?;
                let x = self.thing_as(j.clone(), to, Unfit::Type(&shown)).ok_or(j)?;
                return Ok(block(vec![s], TExpr::new(TK::Cond(whole.boxed(), n.boxed(), x.boxed()), to, span)));
            }
            return self.thing_as(e.clone(), to, Unfit::Type(&shown)).ok_or(e);
        }
        let Some(reader) = self.plain_reader(to) else { return Err(e) };
        let x = self.method_call_typed(e, reader, vec![], span);
        self.try_coerce(x, to)
    }

    /// `p: Player = state["player"]`, `f: Callable = state["on_win"]`
    fn reads_thing(&mut self, to: Ty) -> bool {
        if self.cxr().env.is_std && !self.calls_any || self.strict {
            return false;
        }
        match self.t.get(to) {
            TyK::Func(..) => true,
            TyK::Nom(..) if self.iter_elem(to).is_some_and(|t| self.plain_reader(t).is_some()) => true,
            TyK::Set(_) | TyK::Nom(..) => !self.is_json(to) && self.readable_as(to).is_some(),
            _ => false,
        }
    }

    /// A type like `Decimal`, whose `__from__` takes an int.
    pub(super) fn takes_int(&mut self, t: Ty) -> bool {
        let hook = self.from_hook(t).and_then(|(f, owner)| self.hook_param(f, owner));
        hook.is_some_and(|p| matches!(self.t.kind_ref(p), TyK::Int(_)))
    }

    /// `list(j["tags"])` and the like: nobody else has this list.
    fn is_new(&self, e: &TExpr) -> bool {
        match &e.kind {
            TK::Block(_, x) => self.is_new(x),
            TK::Call(i, _) => match self.insts[i.ix()].kind {
                InstKind::Fn(f) => {
                    let d = self.d.func(f);
                    d.module == crate::modules::PRELUDE && matches!(&**d.name(), "list" | "set" | "dict" | "tuple" | "sorted" | "reversed" | "__other_names")
                }
                _ => false,
            },
            _ => false,
        }
    }

    /// Like `from_json`, but lists and dicts are copied, with everything in them.
    pub(super) fn json_copy(&mut self, e: TExpr, to: Ty) -> Result<TExpr, TExpr> {
        let e = match self.from_json(e, to) {
            Err(e) if self.is_json(e.ty) => e,
            r => return r,
        };
        let span = e.span;
        match self.t.get(to) {
            TyK::Optional(inner) if matches!(self.t.kind_ref(inner), TyK::List(_) | TyK::Dict(..)) => {
                let (s, j) = self.temp("j", e);
                let null = self.method_call_typed(j.clone(), "is_null", vec![], span);
                let x = self.json_copy(j, inner)?;
                let [none, some] = [TK::None, TK::Some(x.boxed())].map(|k| TExpr::new(k, to, span));
                Ok(block(vec![s], TExpr::new(TK::Cond(null.boxed(), none.boxed(), some.boxed()), to, span)))
            }
            k @ (TyK::List(_) | TyK::Dict(..)) => {
                let kind = if matches!(k, TyK::List(_)) { "as_list" } else { "as_dict" };
                let x = self.method_call_typed(e, kind, vec![], span);
                self.json_elements(x, to, true)
            }
            _ => Err(e),
        }
    }

    /// `", ".join(names)` with a `list[Json]`: functions of the library only read such an argument, so a copy will do.
    pub(super) fn plain_elements(&mut self, e: TExpr, to: Ty) -> TExpr {
        let to = if let &TyK::Optional(t) = self.t.kind_ref(to) { t } else { to };
        if self.t.zonk(e.ty) == self.t.zonk(to) { e } else { self.json_elements(e, to, true).unwrap_or_else(|e| e) }
    }

    /// `tags: list[str] = list(j["tags"])`: takes the plain value out of every element.
    fn json_elements(&mut self, e: TExpr, to: Ty, deep: bool) -> Result<TExpr, TExpr> {
        let span = e.span;
        let long = |s: &Self, t: Ty| s.long_tuple(t);
        let (from, item) = match (self.t.get(e.ty), self.t.get(to)) {
            (TyK::List(a), TyK::List(b)) | (TyK::Set(a), TyK::Set(b)) => (a, b),
            (TyK::Dict(k, a), TyK::Dict(l, b)) if *self.t.kind_ref(k) == TyK::Str && *self.t.kind_ref(l) == TyK::Str => (a, b),
            (TyK::Nom(..), TyK::Nom(..)) => match (long(self, e.ty), long(self, to)) {
                (Some(a), Some(b)) => (a, b),
                _ => return Err(e),
            },
            _ => return Err(e),
        };
        // `room = Room(list(things))` where a room has a list for any values
        let takes_any = self.is_json(item) && !self.is_json(from) && self.can_be_any(from);
        if !takes_any && (!self.is_json(from) || !self.reads(item, deep)) {
            return Err(e);
        }
        let item = self.t.zonk(item);
        let empty = match self.t.get(to) {
            TyK::Set(_) => TExpr::new(TK::SetLit(vec![]), to, span),
            TyK::Dict(..) => TExpr::new(TK::DictLit(vec![]), to, span),
            _ => {
                let list = self.t.list(item);
                TExpr::new(TK::ListLit(vec![]), list, span)
            }
        };
        let (s, out) = self.temp("out", empty);
        let mut ss = vec![s];
        let src = match self.t.get(e.ty) {
            TyK::Dict(k, v) => Some(self.dict_walk(e, k, v, "items", span)),
            _ => self.iter_value(e),
        };
        let Some(IterSrc { setup, src: Src::Walk { cond, elem, step, .. }, .. }) = src else { return Ok(TExpr::error(span)) };
        ss.extend(setup);
        let act = |kind| TStmt { kind, span };
        let put = match (self.t.get(to), elem.kind) {
            (TyK::Dict(..), TK::TupleLit(mut kv)) => {
                let (Some(v), Some(k)) = (kv.pop(), kv.pop()) else { return Ok(TExpr::error(span)) };
                let v = self.json_copy(v, item).unwrap_or_else(|x| x);
                let v = self.coerce(v, item, &Why::Part);
                TS::Assign(TExpr::new(TK::DictIndex(out.clone().boxed(), k.boxed()), item, span), v)
            }
            (k, kind) => {
                let x = self.json_copy(TExpr { kind, ..elem }, item).unwrap_or_else(|x| x);
                let x = self.coerce(x, item, &Why::Part);
                let f = if matches!(k, TyK::Set(_)) { Builtin::SetAdd } else { Builtin::ListPush };
                TS::Expr(builtin(f, vec![out.clone(), x], UNIT, span))
            }
        };
        ss.push(act(TS::Loop { cond, body: vec![act(put)], step }));
        let out = if self.long_tuple(to).is_some() { self.prelude_call("tuple", vec![out], span) } else { out };
        Ok(block(ss, out))
    }

    /// The elements can get this type.
    fn reads(&self, t: Ty, deep: bool) -> bool {
        match self.t.get(t) {
            TyK::Optional(t) => self.reads(t, deep),
            TyK::List(t) if deep => self.reads(t, deep),
            TyK::Dict(k, t) if deep => *self.t.kind_ref(k) == TyK::Str && self.reads(t, deep),
            _ => self.plain_reader(t).is_some() || self.is_json(t),
        }
    }

    /// `"Shop " + j["name"]` where the program puts objects with `__radd__` into such values.
    pub(super) fn text_and_any(&mut self, op: BinOp, a: &TExpr, b: &TExpr, span: Span) -> Option<TExpr> {
        let (ja, jb) = (self.is_json(a.ty), self.is_json(b.ty));
        let text = *self.t.kind_ref(if ja { b.ty } else { a.ty }) == TyK::Str;
        if op != BinOp::Add || ja == jb || !text || self.cxr().env.is_std || !self.some_have(if ja { "__add__" } else { "__radd__" }) {
            return None;
        }
        let json = if ja { a.ty } else { b.ty };
        let mut setup = vec![];
        let (a, b) = (self.hold(a.clone(), &mut setup), self.hold(b.clone(), &mut setup));
        let object = self.json_call("__is_thing", vec![if ja { a.clone() } else { b.clone() }], span);
        let [x, y] = [&a, &b].map(|x| self.coerce(x.clone(), json, &Why::Value));
        let asked = self.binary(op, x, y, span);
        let [x, y] = [a, b].map(|x| if self.is_json(x.ty) { self.as_operand(x, ("__as_text", STR), "+", ja) } else { x });
        let text = self.binary(op, x, y, span);
        let (asked, text) = (self.coerce(asked, json, &Why::Value), self.coerce(text, json, &Why::Value));
        Some(block(setup, TExpr::new(TK::Cond(object.boxed(), asked.boxed(), text.boxed()), json, span)))
    }

    /// The value in a `Json` as one of the type that the operator needs. `first`: it is on the left side.
    fn as_operand(&mut self, j: TExpr, (reader, ty): (&str, Ty), sign: &str, first: bool) -> TExpr {
        let span = j.span;
        let args = vec![str_lit(sign, span), boolean(first, span)];
        TExpr { ty, ..self.method_call_typed(j, reader, args, span) }
    }

    /// `"Shop " + j["name"]`, `2.5 * j["count"]`: where the other side decides, the result has a plain type.
    /// Otherwise `Json` has the operators itself.
    pub(super) fn json_operand(&mut self, op: BinOp, a: TExpr, b: TExpr) -> (TExpr, TExpr) {
        let (a, b) = (self.settled(a), self.settled(b));
        let (ja, jb) = (self.is_json(a.ty), self.is_json(b.ty));
        if ja == jb {
            return (a, b);
        }
        let plain = if ja { &b } else { &a };
        let want = match (op, self.t.kind_ref(plain.ty)) {
            (BinOp::Add, TyK::Str) => ("__as_text", STR),
            (BinOp::Mul, TyK::Str | TyK::List(_)) => ("__as_times", INT),
            (BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div | BinOp::FloorDiv | BinOp::Mod | BinOp::Pow, TyK::Float(_)) => ("__as_real", FLOAT),
            _ => return (a, b),
        };
        let (sign, first, second) = super::ops::op_name(op);
        // `2.5 * j["size"]` where the program puts objects with `__rmul__` into such values.
        if !self.cxr().env.is_std && self.some_have(if ja { first } else { second }) {
            return (a, b);
        }
        let sign = if op == BinOp::FloorDiv { "//" } else { sign };
        let mut read = |j: TExpr| self.as_operand(j, want, sign, ja);
        if ja { (read(a), b) } else { (a, read(b)) }
    }

    /// `j["name"].upper()`, `j["tags"].sort()`: the methods of the value inside. Those that several types have are
    /// methods of `Json`.
    pub(super) fn json_inside(&mut self, o: &TExpr, name: &str) -> Option<TExpr> {
        if self.outcome(o.ty).is_some() && !name.starts_with("__") && !self.cxr().env.is_std {
            return Some(self.settled(o.clone()));
        }
        if !self.is_json(o.ty) || name.starts_with("__") {
            return None;
        }
        let json = self.json_type()?;
        let (list, dict) = (self.t.list(json), self.t.dict(STR, json));
        let set = self.t.set(json);
        for (ty, reader) in [(STR, "__str_for"), (list, "__list_for"), (dict, "__dict_for"), (set, "__set_for")] {
            if self.find_method(ty, name, None).is_some() {
                let name = TExpr::new(TK::Str(name.into()), STR, o.span);
                return Some(self.method_call_typed(o.clone(), reader, vec![name], o.span));
            }
        }
        None
    }
}
