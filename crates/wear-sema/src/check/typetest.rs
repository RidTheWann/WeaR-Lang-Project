//! Questions about types that Python answers when the program runs: `isinstance(x, (A, B))`,
//! `type(x) == A`, `type(x) in (int, float)`, `A.__name__`.

use super::calls::{Av, CallArg};
use super::exprs::*;
use super::*;
use crate::linear::Above;
use wear_ir::{Builtin, IntKind};
use wear_syntax::ast::{Arg, CmpOp, Expr, ExprKind, StmtKind};

/// The name of a type of JSON data.
fn basic_kind(k: &TyK) -> Option<&'static str> {
    Some(match k {
        TyK::Int(IntKind::I64) => "int",
        TyK::Float(_) => "float",
        TyK::Bool => "bool",
        TyK::Str => "str",
        TyK::List(_) => "list",
        TyK::Dict(..) => "dict",
        TyK::Set(_) => "set",
        TyK::Tuple(_) => "tuple",
        _ => return None,
    })
}

impl<'a> Checker<'a> {
    /// The `x` of `type(x)` or `x.__class__`.
    pub(super) fn type_of(&self, e: &'a Expr) -> Option<&'a Expr> {
        match &e.kind {
            ExprKind::Call { callee, args } => match (&callee.kind, &args[..]) {
                (ExprKind::Name(n), [Arg { name: None, value }]) => {
                    matches!(self.resolve(n), Res::Entry(en) if en.builtin == Some(Bi::Type)).then_some(value)
                }
                _ => None,
            },
            ExprKind::Attr { obj, name, optional: false } if &*name.name == "__class__" => Some(obj),
            _ => None,
        }
    }

    /// A comparison that asks for the type of a value.
    pub(super) fn asks_type(&self, a: &'a Expr, op: CmpOp, b: &'a Expr) -> bool {
        let types = |e: &'a Expr| self.names_type(e) || self.type_of(e).is_some();
        match op {
            CmpOp::Eq | CmpOp::Ne | CmpOp::Is | CmpOp::IsNot => {
                (self.type_of(a).is_some() && types(b)) || (self.type_of(b).is_some() && types(a))
            }
            CmpOp::In | CmpOp::NotIn => match &b.kind {
                ExprKind::Tuple(ts) | ExprKind::List(ts) | ExprKind::Set(ts) => {
                    self.type_of(a).is_some() && !ts.is_empty() && ts.iter().all(|t| self.names_type(t))
                }
                _ => false,
            },
            _ => false,
        }
    }

    pub(super) fn type_question(&mut self, a: &'a Expr, op: CmpOp, b: &'a Expr, span: Span) -> Cond {
        match (self.type_of(a), self.type_of(b), &b.kind) {
            (Some(x), Some(y), _) => self.same_class(x, y, span),
            (Some(x), None, ExprKind::Tuple(ts) | ExprKind::List(ts) | ExprKind::Set(ts)) if matches!(op, CmpOp::In | CmpOp::NotIn) => {
                self.one_of(x, ts, true, span)
            }
            (Some(x), ..) => self.one_of(x, std::slice::from_ref(b), true, span),
            (None, Some(y), _) => self.one_of(y, std::slice::from_ref(a), true, span),
            _ => self.plain_cond(a),
        }
    }

    /// `isinstance(x, T)` and `isinstance(x, (A, B))`
    pub(super) fn is_instance(&mut self, x: &'a Expr, t: &'a Expr, span: Span) -> Cond {
        match &t.kind {
            ExprKind::Tuple(ts) if !ts.is_empty() => self.one_of(x, ts, false, span),
            _ if self.type_of(t).is_some() => self.of_same_class(x, t, span),
            _ => self.one_of(x, std::slice::from_ref(t), false, span),
        }
    }

    /// `isinstance(x, type(y))`: `x` is an object of every class below the type of `y` that `y` is one of.
    fn of_same_class(&mut self, x: &'a Expr, t: &'a Expr, span: Span) -> Cond {
        let Some(y) = self.type_of(t) else { return self.plain_cond(t) };
        let x = self.expr_wide(x);
        let y = self.value(y, None);
        let y = self.require_value(y);
        let (from, class) = (self.concrete(x.ty), self.concrete(y.ty));
        if self.t.has_error(from) || self.t.has_error(class) || self.t.open_var(from).is_some() && self.put_off(from, x.span) {
            let here = std::mem::take(self.flow());
            return Cond { expr: TExpr::error(span), yes: here.clone(), no: here, known: None };
        }
        if self.is_json(from) || self.is_json(class) || matches!(self.t.kind_ref(class), TyK::Optional(_)) {
            let names = [x, y].map(|v| self.name_of_type(v, span)).into();
            let here = std::mem::take(self.flow());
            return Cond { expr: builtin(Builtin::StrEq, names, BOOL, span), yes: here.clone(), no: here, known: None };
        }
        let mut below = vec![];
        if let (TyK::Nom(d, _), true) = (self.t.get(class), self.is_class(class)) {
            let mut todo = self.d.real_children(d);
            while let Some(d) = todo.pop() {
                if !below.contains(&d) {
                    below.push(d);
                    todo.extend(self.d.real_children(d));
                }
            }
        }
        below.retain(|d| self.d.ty(*d).generics.is_empty());
        below.sort();
        let (mut setup, x) = if x.is_simple() || self.test_path(&x).is_some_and(|p| !p.has_call()) { (vec![], x) } else { self.hoist(x, "x") };
        let (more, y) = if y.is_simple() { (vec![], y) } else { self.hoist(y, "y") };
        setup.extend(more);
        let Cond { mut expr, yes, mut no, mut known } = self.test_for(x.clone(), class, true, span);
        if known != Some(false) {
            let same = match self.t.get(from) {
                TyK::Optional(t) => unwrap(x, t, false),
                _ => x,
            };
            for d in below {
                let t = self.t.mk(TyK::Nom(d, Rc::from([])));
                let [here, there] = [&same, &y].map(|v| self.may_be(v, t, span));
                match (here, there) {
                    (Some(e), _) if matches!(e.kind, TK::Bool(true)) => continue,
                    (_, None) => continue,
                    (Some(e), Some(o)) => expr = and(expr, or(not(o), e)),
                    (None, Some(o)) => expr = and(expr, not(o)),
                }
                known = None;
            }
            if known.is_none() {
                // An object of the type may still be of another class than `y`.
                no = no.join(yes.clone());
            }
        }
        Cond { expr: block(setup, expr), yes, no, known }
    }

    /// Whether the object `x` is of the class `t`; `None` if it never is.
    fn may_be(&mut self, x: &TExpr, t: Ty, span: Span) -> Option<TExpr> {
        let own = self.concrete(x.ty);
        if self.upcast_path(own, t).is_some() {
            return Some(boolean(true, span));
        }
        let some = self.upcast_path(t, own).is_some() || self.sideways(own, t).is_some();
        some.then(|| TExpr::new(TK::IsInstance(x.clone().boxed(), t), BOOL, span))
    }

    /// `x` has one of the types. `exact`: objects of subclasses do not count.
    fn one_of(&mut self, e: &'a Expr, types: &'a [Expr], exact: bool, span: Span) -> Cond {
        let x = self.expr_wide(e);
        let x = self.seen_place(e, x);
        // `best = None` in front of a loop that gives it a value further down: the answer depends on what that is.
        let ty = self.concrete(x.ty);
        let plain = if let &TyK::Optional(t) = self.t.kind_ref(ty) { t } else { ty };
        if self.t.open_var(plain).is_some() && self.put_off(plain, x.span) {
            let here = std::mem::take(self.flow());
            return Cond { expr: TExpr { ty: BOOL, ..TExpr::error(span) }, yes: here.clone(), no: here, known: None };
        }
        let (first, x) = match types.len() {
            1 if !exact => (vec![], x),
            _ if x.is_simple() || self.test_path(&x).is_some_and(|p| !p.has_call()) => (vec![], x),
            _ => self.hoist(x, "x"),
        };
        let mut out: Option<Cond> = None;
        for t in types {
            if let Some(c) = &mut out {
                if c.known == Some(true) {
                    break;
                }
                self.cx().flow = std::mem::take(&mut c.no);
            }
            let next = self.exact_or_sub(x.clone(), t, exact, types.len() > 1, span);
            out = Some(match out {
                None => next,
                Some(c) => {
                    let known = match (c.known, next.known) {
                        (_, Some(true)) => Some(true),
                        (Some(false), k) => k,
                        _ => None,
                    };
                    let expr = match (c.known, next.known) {
                        (Some(false), _) => next.expr,
                        (_, Some(false)) => c.expr,
                        _ => TExpr { span, ..or(c.expr, next.expr) },
                    };
                    Cond { expr, yes: c.yes.join(next.yes), no: next.no, known }
                }
            });
        }
        let Some(mut c) = out else { return Cond { expr: TExpr::error(span), yes: Flow::default(), no: Flow::default(), known: None } };
        c.expr = block(first, c.expr);
        c
    }

    fn exact_or_sub(&mut self, x: TExpr, t: &'a Expr, exact: bool, many: bool, span: Span) -> Cond {
        if self.holds_class(t) {
            return self.of_kinds(x, t, exact, span);
        }
        let ty = self.concrete(x.ty);
        let plain = match self.t.get(ty) {
            TyK::Optional(p) => p,
            _ => ty,
        };
        let target = match self.names_type(t) {
            true => self.expr_type(t),
            false => None,
        };
        // In Python a bool is an int as well, and members of `IntEnum` and `StrEnum` are ints and texts.
        let also = !exact && ty == plain && target.is_some_and(|t| self.is_also(plain, t));
        if also || (target.is_none() && self.is_member(plain, t)) {
            let here = std::mem::take(self.flow());
            return Cond { expr: boolean(true, span), yes: here.clone(), no: here, known: Some(true) };
        }
        if let Some(c) = target.and_then(|t| self.kind_test(&x, t, exact, span)) {
            return c;
        }
        let c = self.type_test(x.clone(), t, many, span);
        let (Some(target), true) = (target, exact) else { return c };
        let &TyK::Nom(d, _) = self.t.kind_ref(target) else { return c };
        if !self.is_class(target) || self.d.ty(d).children.is_empty() || c.known == Some(false) || !self.is_class(plain) {
            return c;
        }
        // An object of a subclass is not one of exactly this class.
        let value = if ty == plain { x } else { unwrap(x, plain, false) };
        let name = match self.outcome(plain) {
            Some(_) => self.name_of_type(value, span),
            None => TExpr::new(TK::TypeName(value.boxed()), STR, span),
        };
        let shown = self.show(target);
        let same = builtin(Builtin::StrEq, vec![name, str_lit(&shown, span)], BOOL, span);
        let Cond { expr, yes, no, known } = c;
        // Here the flow without the test holds: the object may be of a subclass.
        let expr = if known == Some(true) { same } else { and(expr, same) };
        let no = no.join(yes.clone());
        Cond { expr, yes, no, known: None }
    }

    /// A variable, field or call, and not the name of a type.
    fn holds_class(&self, t: &Expr) -> bool {
        if self.cxr().env.is_std || self.names_type(t) {
            return false;
        }
        match &t.kind {
            ExprKind::Name(n) => match self.resolve(n) {
                Res::Var(_) => true,
                Res::Entry(en) => en.var.is_some(),
                _ => false,
            },
            ExprKind::Attr { obj, name, .. } => match self.static_entry(obj) {
                Some(Entry { ty: Some(d), .. }) => self.d.ty(d).consts.iter().any(|c| c.0 == name.name) || self.d.ty(d).fields.iter().any(|f| f.name == name.name),
                Some(Entry { module: Some(m), .. }) => !self.is_std_mod(m) && self.d.scopes[m.0 as usize].get(&name.name).is_some_and(|en| en.var.is_some()),
                Some(_) => false,
                None => self.holds_class(obj),
            },
            ExprKind::Index { obj, .. } => self.holds_class(obj),
            ExprKind::Call { .. } => self.type_of(t).is_none(),
            _ => false,
        }
    }

    /// `isinstance(x, kinds)` where the program keeps classes in a variable. They are functions that make objects, so
    /// their names say which ones: the name of the class of `x` or of a class above it has to be among them.
    fn of_kinds(&mut self, x: TExpr, t: &'a Expr, exact: bool, span: Span) -> Cond {
        let (mut setup, x) = self.hoist(x, "x");
        let kinds = self.value(t, None);
        let kinds = self.require_value(kinds);
        let mut names = vec![];
        let ok = self.class_names(kinds, t.span, &mut setup, &mut names);
        let ty = self.concrete(x.ty);
        let here = std::mem::take(self.flow());
        let cond = |expr| Cond { expr, yes: here.clone(), no: here.clone(), known: None };
        if !ok || self.t.has_error(ty) || self.t.open_var(ty).is_some() && self.put_off(ty, x.span) {
            return cond(TExpr::error(span));
        }
        let test = self.has_kind(x, &names, exact, span);
        cond(block(setup, test))
    }

    /// The names of the classes in `v`, each as a text or as a list of texts.
    fn class_names(&mut self, v: TExpr, at: Span, setup: &mut TBlock, out: &mut Vec<TExpr>) -> bool {
        let span = v.span;
        let ty = self.concrete(v.ty);
        let name = match self.t.get(ty) {
            TyK::Error => return false,
            TyK::Var(_) if self.put_off(ty, span) => return false,
            TyK::Tuple(ts) => {
                let (st, v) = self.hoist(v, "kinds");
                setup.extend(st);
                return ts.iter().enumerate().all(|(i, t)| {
                    let part = TExpr::new(TK::TupleField(v.clone().boxed(), i as u32), *t, span);
                    self.class_names(part, at, setup, out)
                });
            }
            TyK::Func(..) => self.prelude_call("__fn_short_name", vec![v], span),
            TyK::Str => v,
            _ if self.is_json(ty) => self.method_call_typed(v, "__kind_names", vec![], span),
            TyK::List(t) | TyK::Set(t) if matches!(self.t.kind_ref(t), TyK::Func(..)) => self.prelude_call("__kind_names", vec![v], span),
            // `*catch: type[Exception]`
            _ if self.long_tuple(ty).is_some_and(|t| matches!(self.t.kind_ref(t), TyK::Func(..))) => {
                let items = self.fields(ty)[0].1;
                self.prelude_call("__kind_names", vec![TExpr::new(TK::Field(v.boxed(), 0), items, span)], span)
            }
            k => {
                let json = self.json_type();
                match json.filter(|_| matches!(k, TyK::List(_) | TyK::Set(_) | TyK::Nom(..))).map(|j| self.try_coerce(v, j)) {
                    Some(Ok(v)) => self.method_call_typed(v, "__kind_names", vec![], span),
                    _ => {
                        let shown = self.show(ty);
                        self.diag(Diag::error(at, format!("this is a `{shown}`, not a class or a tuple of classes"), format!("ini `{shown}`, bukan kelas atau tuple berisi kelas")));
                        return false;
                    }
                }
            }
        };
        let (st, name) = self.hoist(name, "kind");
        setup.extend(st);
        out.push(name);
        true
    }

    fn named_there(&mut self, name: &TExpr, kinds: &[TExpr], span: Span) -> TExpr {
        let mut found = boolean(false, span);
        for k in kinds {
            let next = match self.t.get(k.ty) {
                TyK::Str => builtin(Builtin::StrEq, vec![k.clone(), name.clone()], BOOL, span),
                _ => self.prelude_call("__is_among", vec![name.clone(), k.clone()], span),
            };
            found = if matches!(found.kind, TK::Bool(false)) { next } else { or(found, next) };
        }
        found
    }

    fn has_kind(&mut self, x: TExpr, kinds: &[TExpr], exact: bool, span: Span) -> TExpr {
        let ty = self.concrete(x.ty);
        if let &TyK::Optional(t) = self.t.kind_ref(ty) {
            let none = self.named_there(&str_lit("NoneType", span), kinds, span);
            let some = self.has_kind(unwrap(x.clone(), t, false), kinds, exact, span);
            return TExpr::new(TK::Cond(is_none(x).boxed(), none.boxed(), some.boxed()), BOOL, span);
        }
        let name = self.name_of_type(x.clone(), span);
        let (setup, name) = self.hoist(name, "name");
        let mut expr = self.named_there(&name, kinds, span);
        if exact {
            return block(setup, expr);
        }
        // Classes above that of `x`, each with the condition that it is one of them.
        let mut above: Vec<(String, Option<TExpr>)> = vec![("object".into(), None)];
        let mut classes = vec![];
        match self.t.get(ty) {
            TyK::Bool => above.push(("int".into(), None)),
            TyK::Nom(d, _) if self.is_class(ty) => {
                for a in self.d.python_line(d).into_iter() {
                    above.push((self.name_above(a), None));
                }
                classes = self.with_children(d);
            }
            _ if self.is_json(ty) => {
                for (kind, name) in [("bool", "int"), ("dict", "dict")] {
                    let test = self.is_kind(x.clone(), kind, span);
                    above.push((name.into(), Some(test)));
                }
                let all = (0..self.d.types.len()).map(|i| DeclId(i as u32));
                classes = all.filter(|d| !self.is_std_mod(self.d.ty(*d).module) && self.d.ty(*d).kind == TypeKind::Class && !self.d.real_children(*d).is_empty()).collect();
            }
            _ => {}
        }
        if let Some(c) = self.container_in(ty) {
            let c = self.t.get(c);
            above.extend(basic_kind(&c).map(|n| (n.to_string(), None)));
        }
        for d in classes {
            if self.d.ty(d).generics.is_empty() && self.d.ty(d).link.is_none() {
                let t = self.t.mk(TyK::Nom(d, Rc::from([])));
                let here = self.flow().clone();
                let test = self.test_for(x.clone(), t, true, span);
                *self.flow() = here;
                above.push((self.name_above(Above::Class(d)), Some(test.expr)));
            }
        }
        above.dedup_by(|a, b| a.0 == b.0 && a.1.is_none() && b.1.is_none());
        for (name, test) in above {
            let named = self.named_there(&str_lit(&name, span), kinds, span);
            expr = or(expr, match test {
                Some(t) => and(named, t),
                None => named,
            });
        }
        block(setup, expr)
    }

    fn name_above(&self, a: Above) -> String {
        match a {
            Above::Python(n) => n.into(),
            Above::Class(d) if Some(d) == self.d.error_class => "Exception".into(),
            Above::Class(d) => self.d.ty(d).name.to_string(),
        }
    }

    /// The classes below `d` that have classes below them.
    fn with_children(&self, d: DeclId) -> Vec<DeclId> {
        let (mut out, mut todo) = (vec![], self.d.real_children(d));
        while let Some(d) = todo.pop() {
            let below = self.d.real_children(d);
            if !below.is_empty() && !out.contains(&d) {
                out.push(d);
                todo.extend(below);
            }
        }
        out
    }

    /// `isinstance(j, dict)` where `j` is a `Json`: only the running program knows.
    pub(super) fn kind_test(&mut self, x: &TExpr, target: Ty, exact: bool, span: Span) -> Option<Cond> {
        let (ty, optional) = match self.t.get(x.ty) {
            TyK::Optional(p) => (p, true),
            _ => (x.ty, false),
        };
        let name = match self.t.get(target) {
            TyK::Int(IntKind::I64) if exact => "type int",
            k => basic_kind(&k)?,
        };
        if !self.has_kinds(ty) {
            return None;
        }
        let expr = if optional {
            let (st, r) = self.hoist(x.clone(), "o");
            let test = self.is_kind(unwrap(r.clone(), ty, false), name, span);
            block(st, and(not(is_none(r)), test))
        } else {
            self.is_kind(x.clone(), name, span)
        };
        let no = self.cxr().flow.clone();
        if let (true, Some(p)) = (optional, self.test_path(x)) {
            self.set_narrow(p, ty);
        }
        Some(Cond { expr, yes: std::mem::take(self.flow()), no, known: None })
    }

    /// The type holds values of several Python types, as `Json` does.
    pub(super) fn has_kinds(&mut self, ty: Ty) -> bool {
        !self.cxr().env.is_std && self.find_method(ty, "__is_kind__", Some(1)).is_some()
    }

    pub(super) fn is_kind(&mut self, x: TExpr, name: &str, span: Span) -> TExpr {
        self.method_call_typed(x, "__is_kind__", vec![str_lit(name, span)], span)
    }

    fn is_also(&mut self, ty: Ty, target: Ty) -> bool {
        let value = match self.t.get(target) {
            TyK::Int(IntKind::I64) if ty == BOOL => return true,
            TyK::Int(IntKind::I64) => true,
            TyK::Str => false,
            TyK::Tuple(ts) if ts.is_empty() => return self.is_named_tuple(ty),
            _ => return false,
        };
        self.is_plain_enum(ty) && self.find_method(ty, "__int__", Some(0)).is_some() == value
    }

    /// `isinstance(x, Enum)`: the base classes of enums are no types here.
    fn is_member(&mut self, ty: Ty, t: &Expr) -> bool {
        let name = match &t.kind {
            ExprKind::Name(n) if self.d.lookup(self.cxr().env.module, n).is_none() => n,
            ExprKind::Attr { name, .. } => &name.name,
            _ => return false,
        };
        let &TyK::Nom(d, _) = self.t.kind_ref(ty) else { return false };
        let flag = self.d.ty(d).methods.contains_key("__values__");
        &**name == "Enum" && (self.d.ty(d).kind == TypeKind::Enum || flag)
    }

    /// `type(a) == type(b)`
    fn same_class(&mut self, a: &'a Expr, b: &'a Expr, span: Span) -> Cond {
        let (x, y) = (self.value(a, None), self.value(b, None));
        let (x, y) = self.seen_both(CmpOp::Eq, (a, x), (b, y));
        let (s, t) = (self.concrete(x.ty), self.concrete(y.ty));
        if self.is_json(s) || self.is_json(t) {
            let names = [x, y].map(|v| self.name_of_type(v, span)).into();
            let here = std::mem::take(self.flow());
            return Cond { expr: builtin(Builtin::StrEq, names, BOOL, span), yes: here.clone(), no: here, known: None };
        }
        let here = std::mem::take(self.flow());
        let open = |c: &Self, ty: Ty| match c.t.get(ty) {
            TyK::Nom(d, _) => c.is_class(ty) && !c.d.ty(d).children.is_empty(),
            TyK::Error => true,
            _ => false,
        };
        let (expr, known) = if open(self, s) || open(self, t) {
            let names = [x, y].map(|v| TExpr::new(TK::TypeName(v.boxed()), STR, span)).into();
            (builtin(Builtin::StrEq, names, BOOL, span), None)
        } else {
            let same = self.t.zonk(s) == self.t.zonk(t);
            let effects = [x, y].into_iter().filter(|v| !v.is_simple()).map(|v| TStmt { kind: TS::Expr(v), span });
            (block(effects.collect(), boolean(same, span)), Some(same))
        };
        Cond { expr, yes: here.clone(), no: here, known }
    }

    /// The name of the class of `x` without its type arguments, as Python has it.
    /// What `type(x)` gives.
    pub(super) fn type_text(&mut self, x: TExpr, span: Span) -> TExpr {
        let ty = self.concrete(x.ty);
        // `last = None` in front of the loop that gives it a value: the answer depends on what is there.
        if let (TyK::Optional(t), false) = (self.t.get(ty), self.cxr().env.is_std) {
            if self.t.open_var(t).is_some() && self.put_off(t, x.span) {
                return TExpr { ty: STR, ..TExpr::error(span) };
            }
            return self.name_of_type(x, span);
        }
        if self.is_json(ty) { self.name_of_type(x, span) } else { TExpr::new(TK::TypeName(x.boxed()), STR, span) }
    }

    /// `t == int` and `t in (Dog, str)` after `t = type(x)`: the variable has the name of a class.
    pub(super) fn asks_class_name(&self, a: &'a Expr, op: CmpOp, b: &'a Expr) -> bool {
        let has_name = |s: &Self, e: &Expr| !s.class_names.is_empty() && s.view_place(e).is_some_and(|p| s.class_names.contains(&p));
        match op {
            CmpOp::Eq | CmpOp::Ne | CmpOp::Is | CmpOp::IsNot => has_name(self, a) && self.names_type(b) || has_name(self, b) && self.names_type(a),
            CmpOp::In | CmpOp::NotIn => match &b.kind {
                ExprKind::Tuple(ts) | ExprKind::List(ts) | ExprKind::Set(ts) => !ts.is_empty() && has_name(self, a) && ts.iter().all(|t| self.names_type(t)),
                _ => false,
            },
            _ => false,
        }
    }

    pub(super) fn class_name_is(&mut self, a: &'a Expr, b: &'a Expr, span: Span) -> TExpr {
        let (var, kinds) = match &b.kind {
            ExprKind::Tuple(ts) | ExprKind::List(ts) | ExprKind::Set(ts) => (a, &ts[..]),
            _ if self.names_type(a) => (b, std::slice::from_ref(a)),
            _ => (a, std::slice::from_ref(b)),
        };
        let mut found = boolean(false, span);
        for k in kinds {
            let name = self.value(var, None);
            let next = self.is_named_type(name, k, span);
            found = if matches!(found.kind, TK::Bool(false)) { next } else { or(found, next) };
        }
        found
    }

    /// The text `name` is what `type(x)` gives for objects of exactly the class `k`.
    pub(super) fn is_named_type(&mut self, name: TExpr, k: &'a Expr, span: Span) -> TExpr {
        let basic = match &k.kind {
            ExprKind::Name(n) if self.static_entry(k).is_none_or(|en| en.ty.is_none()) && is_basic_type(n) => match &**n {
                "list" | "set" | "dict" | "tuple" => Some(n.to_string()),
                _ => self.expr_type(k).map(|t| self.show(t)),
            },
            _ => None,
        };
        let Some(basic) = basic else {
            let class = self.value(k, None);
            return self.cmp_typed(CmpOp::Eq, name, class, span);
        };
        if self.kind(name.ty) != TyK::Str {
            let kind = str_lit(&basic, span);
            return self.cmp_typed(CmpOp::Eq, name, kind, span);
        }
        let name = self.prelude_call("__short_name", vec![name], span);
        builtin(Builtin::StrEq, vec![name, str_lit(&basic, span)], BOOL, span)
    }

    pub(super) fn name_of_type(&mut self, x: TExpr, span: Span) -> TExpr {
        self.long_name_of_type(x, false, span)
    }

    /// `long`: with the classes around it, `Stack._Node`
    fn long_name_of_type(&mut self, x: TExpr, long: bool, span: Span) -> TExpr {
        if self.is_json(x.ty) || self.outcome(x.ty).is_some() {
            return self.method_call_typed(x, "__type_name", vec![], span);
        }
        let ty = self.concrete(x.ty);
        if let &TyK::Optional(t) = self.t.kind_ref(ty) {
            let (st, r) = self.temp("o", x);
            let name = self.long_name_of_type(unwrap(r.clone(), t, false), long, span);
            let parts = [is_none(r), str_lit("NoneType", span), name].map(TExpr::boxed);
            let [test, none, name] = parts;
            return block(vec![st], TExpr::new(TK::Cond(test, none, name), STR, span));
        }
        let shown = self.show(ty);
        if let (TyK::Nom(d, args), true) = (self.t.get(ty), self.is_class(ty) && !self.is_generator(ty)) {
            let generic = !args.is_empty() || self.d.ty(d).children.iter().any(|c| !self.d.ty(*c).generics.is_empty());
            let full = TExpr::new(TK::TypeName(x.boxed()), STR, span);
            let name = if generic { self.prelude_call("__short_name", vec![full], span) } else { full };
            let inner = self.d.ty(d).name.contains('.') || self.classes_below(ty).into_iter().any(|t| matches!(self.t.kind_ref(t), &TyK::Nom(d, _) if self.d.ty(d).name.contains('.')));
            return if inner && !long { self.prelude_call("__last_name", vec![name], span) } else { name };
        }
        let name = match self.t.get(ty) {
            TyK::Tuple(_) => "tuple",
            TyK::NoneT => "NoneType",
            _ if self.is_generator(ty) => "generator",
            _ => shown.split('[').next().unwrap_or(&shown),
        };
        let name = str_lit(if long { name } else { crate::inner_classes::last(name) }, span);
        if x.is_simple() { name } else { block(vec![TStmt { kind: TS::Expr(x), span }], name) }
    }

    /// `issubclass(Dog, Animal)`, `issubclass(cls, (A, B))`: known when the program is compiled.
    pub(super) fn is_subclass_call(&mut self, args: &[CallArg<'a>], span: Span) -> Option<TExpr> {
        let [CallArg { name: None, value: Av::E(sub) }, CallArg { name: None, value: Av::E(base) }] = args else { return None };
        let bases: Vec<&Expr> = match &base.kind {
            ExprKind::Tuple(xs) => xs.iter().collect(),
            _ => vec![*base],
        };
        if !self.names_type(sub) || !bases.iter().all(|b| self.names_type(b)) {
            return None;
        }
        let sub = self.expr_type(sub)?;
        let mut found = false;
        for b in bases {
            let b = self.expr_type(b)?;
            // `bool` is a kind of `int` in Python.
            let truth = *self.t.kind_ref(sub) == TyK::Bool && b == INT;
            found |= truth || self.t.shallow(sub) == self.t.shallow(b) || self.is_subtype(sub, b);
        }
        Some(boolean(found, span))
    }

    /// `Dog.__doc__`, `f.__doc__`, `Dog.bark.__doc__`: the text at the start of the body, if there is one.
    pub(super) fn doc_of(&mut self, obj: &'a Expr) -> Option<Option<&'a str>> {
        let en = match &obj.kind {
            ExprKind::Name(n) => match self.resolve(n) {
                Res::Entry(en) if en.var.is_none() => en,
                _ => return None,
            },
            ExprKind::Attr { obj: class, name, .. } => match self.static_entry(obj) {
                Some(en) => en,
                None => {
                    let (_, found) = self.d.find_method(self.static_entry(class)?.ty?, &name.name)?;
                    return Some(self.d.func(*found.first()?).def.doc.as_deref());
                }
            },
            _ => return None,
        };
        let Some(d) = en.ty else { return Some(self.d.func(*en.funcs.first()?).def.doc.as_deref()) };
        let (module, at) = (self.d.ty(d).module, self.d.ty(d).span);
        self.loaded.mods[module.0 as usize].ast.body.iter().find_map(|s| match &s.kind {
            StmtKind::Class(c) if c.name.span == at => Some(c.doc.as_deref()),
            _ => None,
        })
    }

    /// The classes in `Dog.__mro__` or `Dog.__bases__`, as a list.
    pub(super) fn class_line(&mut self, d: DeclId, direct: bool, span: Span) -> TExpr {
        let mut line = self.d.python_line(d);
        if direct {
            let mut bases: Vec<Above> = self.d.ty(d).direct.iter().map(|b| Above::Class(b.0)).collect();
            for (i, n) in self.d.ty(d).unsaid.iter().rev() {
                let known = line.iter().find(|a| matches!(a, Above::Python(p) if **p == **n));
                bases.splice(*i..*i, known.cloned());
            }
            line = if bases.is_empty() { vec![Above::Python("object")] } else { bases };
        }
        let mut parts = vec![];
        for a in line {
            let (name, module) = match a {
                Above::Class(d) => self.class_and_module(d),
                Above::Python(n) => (n.into(), if n == "ABC" { "abc" } else if n == "Protocol" || n == "Generic" { "typing" } else { "" }.to_string()),
            };
            let shown = str_lit(&class_text(&module, &name), span);
            parts.push(self.prelude_call("__type_info", vec![str_lit(&name, span), shown], span));
        }
        let ty = self.t.list(parts[0].ty);
        TExpr::new(TK::ListLit(parts), ty, span)
    }

    /// The name of a class and its module, which is empty for what is always there.
    fn class_and_module(&self, d: DeclId) -> (Name, String) {
        let (t, m) = (self.d.ty(d), self.d.ty(d).module);
        let own = if m == self.loaded.main { "__main__".to_string() } else { self.loaded.mods[m.0 as usize].name.clone() };
        let lib = self.is_std_mod(m) && m == crate::modules::PRELUDE;
        match &*t.name {
            _ if Some(d) == self.d.error_class => ("Exception".into(), String::new()),
            n => (Name::from(n), if lib { String::new() } else { own }),
        }
    }

    /// What `defaultdict(Counter)` shows for the function that makes the values, which is known by their type only.
    pub(super) fn class_of_all(&mut self, values: TExpr, span: Span) -> TExpr {
        let ty = self.concrete(values.ty);
        let &TyK::List(t) = self.t.kind_ref(ty) else { return TExpr::error(span) };
        let class = match self.t.get(t) {
            TyK::Int(_) => "int",
            TyK::Float(_) => "float",
            TyK::Str => "str",
            TyK::Bool => "bool",
            TyK::List(_) => "list",
            TyK::Dict(..) => "dict",
            TyK::Set(_) => "set",
            TyK::Tuple(_) => "tuple",
            TyK::Nom(d, _) if !self.is_json(t) => {
                let (name, module) = self.class_and_module(d);
                return str_lit(&class_text(&module, &name), span);
            }
            _ => return str_lit("<function>", span),
        };
        str_lit(&class_text("", class), span)
    }

    /// `type(x).__name__`, `Dog.__name__`, `f.__name__`; `long`: `__qualname__`
    pub(super) fn type_name(&mut self, obj: &'a Expr, long: bool, span: Span) -> Option<TExpr> {
        if let Some(x) = self.type_of(obj) {
            // The class of `self` is known before its fields have values.
            let whole = matches!(&x.kind, ExprKind::Name(n) if &**n == "self");
            let before = self.cxr().init.as_ref().filter(|_| whole).map(|i| (i.leaks, i.escapes.len()));
            let x = self.value(x, None);
            if let (Some((leaks, n)), Some(i)) = (before, &mut self.cx().init) {
                i.leaks = leaks;
                i.escapes.truncate(n);
            }
            let x = self.require_value(x);
            return Some(self.long_name_of_type(x, long, span));
        }
        if self.names_type(obj) {
            if matches!(&obj.kind, ExprKind::Name(n) if &**n == "tuple") {
                return Some(str_lit("tuple", span));
            }
            let t = self.expr_type(obj)?;
            let shown = self.show(t);
            // `Stack[int]` is the class `Stack`.
            let name = shown.split('[').next().unwrap_or(&shown);
            return Some(str_lit(if long { name } else { crate::inner_classes::last(name) }, span));
        }
        let func = match &obj.kind {
            ExprKind::Name(n) => match self.resolve(n) {
                Res::Fn(f) => Some(f),
                Res::Var(v) => {
                    let def = self.cxr().vars[v.ix()].def?;
                    if let (true, Some(l)) = (long, self.cxr().made.get(&v).and_then(|l| self.lambdas.get(l.ix()))) {
                        return Some(str_lit(&l.called.clone(), span));
                    }
                    return Some(str_lit(&crate::decls::short_name(def), span));
                }
                Res::Entry(en) if en.var.is_none() => en.funcs.first().copied(),
                _ => None,
            },
            ExprKind::Attr { obj: of, name, .. } => match (self.static_entry(obj), &of.kind) {
                (Some(en), _) => en.funcs.first().copied(),
                // `Dog.speak`, `dog.speak`: the types of its parameters do not matter.
                (None, ExprKind::Name(n)) => {
                    let ty = match self.resolve(n) {
                        Res::Var(v) => Some(self.var_ty(v)),
                        _ => self.basic_type(of),
                    };
                    let inherited = |s: &Self| s.d.find_method(s.static_entry(of)?.ty?, &name.name).map(|(_, fs)| fs[0]);
                    let f = ty.and_then(|t| self.find_method(t, &name.name, None)).map(|(f, _)| f);
                    f.or_else(|| inherited(self)).filter(|f| !self.d.func(*f).marks.getter)
                }
                _ => None,
            },
            _ => self.static_entry(obj).and_then(|en| en.funcs.first().copied()),
        };
        let name = self.called(func?);
        Some(str_lit(if long { &name } else { name.rsplit('.').next().unwrap_or(&name) }, span))
    }
}

/// As Python shows a class
fn class_text(module: &str, name: &str) -> String {
    let dot = if module.is_empty() { "" } else { "." };
    format!("<class '{module}{dot}{name}'>")
}
