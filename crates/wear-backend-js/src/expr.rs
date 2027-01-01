//! Expressions.

use crate::func::{builtin_range, fits_int32, op_prec, op_text, Dest, Fx};
use crate::js::{self, prec, Js, Kind, Range, ANY_INT, INT32, MAX_SAFE};
use wear_ir::*;

/// Piece of a string under construction.
enum Piece {
    Text(String),
    Value(Js, TypeId),
}

/// Translates the value at the end of a block or branch.
type Tail<'t> = &'t mut dyn FnMut(&mut Fx<'_, '_>, &Expr) -> Js;

impl<'c, 'a> Fx<'c, 'a> {
    pub fn expr(&mut self, e: &Expr) -> Js {
        match &e.kind {
            ExprKind::Int(v) => {
                let js = Js::int(*v);
                if (-MAX_SAFE..=MAX_SAFE).contains(v) {
                    return js;
                }
                // Cannot be represented: the program stops when it gets here.
                let at = self.at(e.span);
                let int = self.cx.rt("$int");
                Js::call(format!("{int}({}, {at})", js.text), Kind::Panics)
            }
            ExprKind::Float(v) => js::number(if self.is_f32(e.ty) { *v as f32 as f64 } else { *v }),
            ExprKind::Bool(v) => Js::atom(v.to_string(), Kind::Const),
            ExprKind::Str(s) => {
                self.cx.literal(s);
                Js::atom(js::quote(s), Kind::Const)
            }
            ExprKind::None => Js::atom("null", Kind::Const),
            ExprKind::Some(v) | ExprKind::Upcast(v) | ExprKind::Downcast(v) => self.expr(v),
            ExprKind::Local(l) => {
                let i = l.0 as usize;
                let name = match &self.locals[i] {
                    Some(n) => n.clone(),
                    // Not declared: only possible in code that sema proved unreachable.
                    None => {
                        let name = self.cx.names.local(&self.f.locals[i].name);
                        self.line(&format!("let {name};"));
                        self.locals[i] = Some(name.clone());
                        name
                    }
                };
                let kind = if self.facts.assigned[i] { Kind::Read } else { Kind::Const };
                Js { range: self.ranges[i], ..Js::atom(name, kind) }
            }
            ExprKind::Global(g) => {
                let global = &self.cx.p.globals[g.0 as usize];
                let range = self.cx.ranges.global(*g, self.cx.type_range(global.ty));
                let name = Js { range, ..Js::atom(self.cx.globals[g.0 as usize].clone(), Kind::Read) };
                if !global.needs_check {
                    return name;
                }
                let at = self.at(e.span);
                let unset = self.cx.rt("$unset");
                Js::nullish(&name, &Js::call(format!("{unset}({}, {at})", js::quote(&global.name)), Kind::Panics))
            }
            ExprKind::FuncRef(f) => {
                let name = Js::atom(self.cx.funcs[f.0 as usize].clone(), Kind::Const);
                self.with_origin(*f, name, &[])
            }
            ExprKind::CurrentClosure => match &mut self.self_name {
                Some((name, used)) => {
                    *used = true;
                    Js::atom(name.clone(), Kind::Const)
                }
                None => Js::atom(self.cx.funcs[self.id.0 as usize].clone(), Kind::Const),
            },
            ExprKind::Closure { func, captures } => {
                let captured: Vec<String> = captures.iter().map(|l| self.locals[l.0 as usize].clone().unwrap_or_default()).collect();
                let closure = self.closure(*func, captures);
                self.with_origin(*func, closure, &captured)
            }
            ExprKind::Unary(op, a) => self.unary(*op, a, e),
            ExprKind::Binary(op, a, b) => {
                let at = self.at(e.span);
                let (raw, limits) = self.binary(*op, a, b, &at);
                self.check(raw, limits, &at)
            }
            ExprKind::And(a, b) => self.logic(a, b, true),
            ExprKind::Or(a, b) => self.logic(a, b, false),
            ExprKind::Cond(c, a, b) => self.cond(c, a, b, &mut |fx, e| fx.expr(e)),
            ExprKind::Block(stmts, v) => self.block_expr(stmts, v, &mut |fx, e| fx.expr(e)),
            ExprKind::Cast(a) => self.cast(a, e),
            ExprKind::IsInstance(a, c) => {
                let a = self.expr(a);
                let class = self.cx.class(*c);
                Js::binary(&a, "instanceof", &Js::atom(class, Kind::Const), prec::REL)
            }
            ExprKind::IsNone(a) => {
                let a = self.expr(a);
                Js::compare(&a, "===", &Js::atom("null", Kind::Const), true)
            }
            ExprKind::Unwrap { expr, checked } => {
                let v = self.expr(expr);
                if !checked {
                    return Js { range: self.cx.type_range(e.ty), ..v };
                }
                let at = self.at(e.span);
                let none = self.cx.rt("$none");
                Js { range: self.cx.type_range(e.ty), ..Js::nullish(&v, &Js::call(format!("{none}({at})"), Kind::Panics)) }
            }
            ExprKind::Call(f, args) => {
                let args = self.args(e, Some(*f), args);
                let name = self.cx.funcs[f.0 as usize].clone();
                let range = self.cx.ranges.returned(*f, self.cx.type_range(e.ty));
                Js { range, ..self.call(name, &args, e.ty) }
            }
            ExprKind::CallVirtual(slot, args) => {
                let args = self.args(e, None, args);
                let Some((receiver, rest)) = args.split_first() else { return Js::atom("undefined", Kind::Const) };
                let name = self.cx.slots[slot.0 as usize].clone();
                self.call(format!("{}.{name}", receiver.object()), rest, e.ty)
            }
            ExprKind::CallClosure(callee, args) => {
                let mut done = vec![self.expr(callee)];
                // A closure may be replaced while the arguments are evaluated.
                for a in args {
                    self.before(a, &mut done);
                }
                let args = self.args(e, None, args);
                self.call(done[0].object(), &args, e.ty)
            }
            ExprKind::CallExtern(id, args) => {
                let args = self.seq(&args.iter().collect::<Vec<_>>());
                self.cx.call_extern(*id, &args)
            }
            ExprKind::Builtin(b, args) => self.builtin(*b, args, e),
            ExprKind::New(c) => Js::call(format!("new {}()", self.cx.class(*c)), Kind::Pure),
            ExprKind::StructLit(s, args) => {
                let args = self.store_all(args, Dest::Part);
                let name = self.cx.structs[s.0 as usize].clone();
                let kind = args.iter().map(|a| a.kind).max().unwrap_or(Kind::Pure).max(Kind::Pure);
                Js::call(format!("new {name}({})", join(&args)), kind)
            }
            ExprKind::EnumLit(id, variant, args) => {
                let en = &self.cx.p.enums[id.0 as usize];
                if en.is_plain() {
                    return Js::int(*variant as i128);
                }
                if args.is_empty() {
                    return Js::atom(self.cx.singleton(*id, *variant), Kind::Const);
                }
                let args = self.store_all(args, Dest::Store);
                let kind = args.iter().map(|a| a.kind).max().unwrap_or(Kind::Pure).max(Kind::Pure);
                Js::call(format!("new {}({variant}, {})", self.cx.enums[id.0 as usize], join(&args)), kind)
            }
            ExprKind::TupleLit(args) | ExprKind::ListLit(args) => {
                let dest = if matches!(e.kind, ExprKind::TupleLit(_)) { Dest::Part } else { Dest::Store };
                let args = self.store_all(args, dest);
                let kind = args.iter().map(|a| a.kind).max().unwrap_or(Kind::Pure).max(Kind::Pure);
                Js::atom(format!("[{}]", join(&args)), kind)
            }
            ExprKind::SetLit(args) => {
                let items = self.store_all(args, Dest::Store);
                let Type::Set(key) = *self.ty(e.ty) else { return Js::atom("null", Kind::Const) };
                self.container("$set", "$Set", key, &items)
            }
            ExprKind::DictLit(pairs) => {
                let list: Vec<&Expr> = pairs.iter().flat_map(|(k, v)| [k, v]).collect();
                let items = self.store_refs(&list, Dest::Store);
                let Type::Dict(key, _) = *self.ty(e.ty) else { return Js::atom("null", Kind::Const) };
                self.container("$dict", "$Dict", key, &items)
            }
            ExprKind::Field(b, _) | ExprKind::TupleField(b, _) => {
                let base = self.expr(b);
                let js = self.member(&base, e);
                Js { range: self.place_range(e), ..js }
            }
            ExprKind::EnumTag(a) => {
                let v = self.expr(a);
                let Type::Enum(id) = *self.ty(a.ty) else { return v };
                let en = &self.cx.p.enums[id.0 as usize];
                let range = (0, en.variants.len() as i128 - 1);
                if en.is_plain() {
                    return Js { range, ..v };
                }
                let kind = if v.kind == Kind::Read { Kind::Read } else { v.kind };
                Js { range, ..Js::call(format!("{}.tag", v.object()), kind) }
            }
            ExprKind::EnumField(a, _, i) => {
                let v = self.expr(a);
                Js { range: self.cx.type_range(e.ty), ..Js::call(format!("{}._{i}", v.object()), v.kind) }
            }
            ExprKind::Index { list, index, unchecked } => {
                let at = self.at(e.span);
                let mut done = self.seq(&[list]);
                self.before(index, &mut done);
                let i = self.index_value(index);
                let mut xs = done.remove(0);
                let mut first = xs.object();
                if !unchecked && (xs.kind > Kind::Read || i.kind == Kind::Effect) {
                    // The list is needed twice.
                    let name = self.slot();
                    first = format!("({name} = {})", xs.arg());
                    xs = Js { kind: xs.kind, ..Js::atom(name, Kind::Const) };
                }
                let kind = xs.kind.max(i.kind);
                let bytes = self.is_bytes(list);
                if !unchecked && self.is_number(e.ty) && i.range.1 < 0 && i.range.0 == i.range.1 && xs.kind <= Kind::Read {
                    // `xs[-1]`
                    let read = Js::call(format!("{0}[{0}.length - {1}]", xs.object(), -i.range.0), kind);
                    return Js { range: self.cx.type_range(e.ty), ..self.or_out_of_range(&read, &xs, &i, &at) };
                }
                if !unchecked && (bytes || self.is_number(e.ty)) && quick_index(&i) {
                    let read = Js::call(format!("{first}[{}]", i.arg()), kind);
                    let read = self.or_out_of_range(&read, &xs, &i, &at);
                    if bytes {
                        return Js::compare(&read, "===", &Js::int(1), true);
                    }
                    return Js { range: self.cx.type_range(e.ty), ..read };
                }
                let index = if *unchecked { i.arg() } else { self.checked_index(&xs, &i, &at) };
                let kind = if *unchecked { kind.max(Kind::Read) } else { kind.max(Kind::Panics) };
                let read = Js::call(format!("{first}[{index}]"), kind);
                if bytes {
                    return Js::compare(&read, "===", &Js::int(1), true);
                }
                Js { range: self.cx.type_range(e.ty), ..read }
            }
            ExprKind::DictIndex(d, k) => {
                let at = self.at(e.span);
                let done = self.seq(&[d, k]);
                self.cx.rt("$Dict");
                let show = self.key_text(k.ty);
                let kind = done[0].kind.max(done[1].kind).max(Kind::Panics);
                Js { range: self.cx.type_range(e.ty), ..Js::call(format!("{}.at({}, {at}{show})", done[0].object(), done[1].arg()), kind) }
            }
        }
    }

    /// Further argument that tells how to write a missing key in the panic.
    pub fn key_text(&mut self, key: TypeId) -> String {
        match self.ty(key) {
            Type::Str | Type::Int(_) | Type::Bool => String::new(),
            Type::Float(_) => format!(", {}", self.cx.rt(if self.is_f32(key) { "$float32" } else { "$float" })),
            _ => ", null".into(),
        }
    }

    fn call(&mut self, callee: String, args: &[Js], ret: TypeId) -> Js {
        Js { range: self.cx.type_range(ret), ..Js::call(format!("{callee}({})", join(args)), Kind::Effect) }
    }

    fn container(&mut self, make: &'static str, class: &'static str, key: TypeId, items: &[Js]) -> Js {
        let ops = self.cx.key_ops(key);
        let kind = items.iter().map(|a| a.kind).max().unwrap_or(Kind::Pure).max(Kind::Pure);
        if items.is_empty() {
            let class = self.cx.rt(class);
            return Js::call(format!("new {class}({})", ops.unwrap_or_else(|| "null".into())), kind);
        }
        let make = self.cx.rt(make);
        let ops = ops.map_or(String::new(), |o| format!(", {o}"));
        Js::call(format!("{make}([{}]{ops})", join(items)), kind)
    }

    /// Operands that become part of a new object.
    fn store_all(&mut self, args: &[Expr], dest: Dest) -> Vec<Js> {
        self.store_refs(&args.iter().collect::<Vec<_>>(), dest)
    }

    fn store_refs(&mut self, args: &[&Expr], dest: Dest) -> Vec<Js> {
        let mut done = vec![];
        for a in args {
            self.before(a, &mut done);
            let v = self.own(a, dest);
            done.push(v);
        }
        done
    }

    fn is_f32(&self, ty: TypeId) -> bool {
        matches!(self.ty(ty), Type::Float(FloatKind::F32))
    }

    // ------------------------------------------------------------- closures

    /// The function value `f`, marked for `$sameFn` and `$fnName`.
    fn with_origin(&mut self, func: FuncId, f: Js, captured: &[String]) -> Js {
        let object = captured.first().map_or("null", |s| s);
        let after = self.cx.p.funcs[func.0 as usize].called_as;
        let f = match &self.cx.p.funcs[func.0 as usize].called {
            Some(_) if self.cx.names_functions && after.is_some() => {
                let name = after.and_then(|i| captured.get(i as usize)).map_or("null", |s| s);
                Js::call(format!("{}({}, {}({name}))", self.cx.rt("$called"), f.text, self.cx.rt("$nameOf")), Kind::Pure)
            }
            Some(name) if self.cx.names_functions => {
                let name = js::quote(name);
                Js::call(format!("{}({}, {name})", self.cx.rt("$called"), f.text), Kind::Pure)
            }
            _ => f,
        };
        let origin = match &self.cx.p.funcs[func.0 as usize].origin {
            Some(o) if &*o.name == wear_ir::WRAPPER => {
                if !self.cx.compares_functions && !self.cx.names_functions {
                    return f;
                }
                return Js::call(format!("{}({}, {object})", self.cx.rt("$wraps"), f.text), Kind::Pure);
            }
            Some(o) if self.cx.compares_functions => o,
            _ => return f,
        };
        let (name, object) = (js::quote(&origin.name), if origin.bound { object } else { "null" });
        let mark = self.cx.rt("$origin");
        Js::call(format!("{mark}({}, {name}, {object})", f.text), Kind::Pure)
    }

    fn closure(&mut self, func: FuncId, captures: &[LocalId]) -> Js {
        let g = &self.cx.p.funcs[func.0 as usize];
        let outer: Vec<_> = captures.iter().map(|l| (self.locals[l.0 as usize].clone(), self.ranges[l.0 as usize])).collect();
        self.cx.names.open_scope();
        let short = g.name.rsplit(['.', ' ']).next().unwrap_or(&g.name);
        let short = short.split('[').next().unwrap_or(short);
        let wanted = if js::is_identifier(short) { short } else { "recurse" };
        let name = self.cx.names.local(wanted);
        let indent = self.indent + 1;
        let mut fx = Fx::new(&mut *self.cx, func, indent);
        for (inner, (name, range)) in g.captures.iter().zip(outer) {
            let i = inner.0 as usize;
            fx.locals[i] = name;
            if !fx.facts.assigned[i] {
                fx.ranges[i] = range;
            }
        }
        fx.self_name = Some((name.clone(), false));
        let params = fx.params();
        fx.body();
        let recursive = fx.self_name.as_ref().is_some_and(|s| s.1);
        let body = std::mem::take(&mut fx.out);
        self.cx.names.close_scope();
        let close = "  ".repeat(self.indent);
        let text = if recursive {
            format!("function {name}({params}) {{\n{body}{close}}}")
        } else {
            let one = body.strip_suffix(";\n").map(str::trim_start).and_then(|b| b.strip_prefix("return "));
            match one {
                Some(v) if !v.contains('\n') && !v.starts_with('{') => format!("({params}) => {v}"),
                _ if body.is_empty() => format!("({params}) => {{}}"),
                _ => format!("({params}) => {{\n{body}{close}}}"),
            }
        };
        Js::new(text, prec::ASSIGN, Kind::Pure)
    }

    // ------------------------------------------------- conditions and blocks

    fn unary(&mut self, op: UnOp, a: &Expr, e: &Expr) -> Js {
        let v = self.expr(a);
        match (op, self.ty(e.ty)) {
            (UnOp::Not, _) => v.negated(),
            (UnOp::Neg, Type::Int(kind)) => {
                let (lo, hi) = (-v.range.1, -v.range.0);
                // `-x` is -0 for x = 0, which floats made from it would show.
                let raw = if v.range.0 > 0 || v.range.1 < 0 || kind.bits() < 64 { Js::prefix("-", &v) } else { Js::binary(&Js::int(0), "-", &v, prec::ADD) };
                let at = self.at(e.span);
                let (raw, limits) = self.wrap(raw.ranged(lo, hi), *kind, kind.bits() < 64 && v.range.0 <= 0 && v.range.1 >= 0);
                self.check(raw, limits, &at)
            }
            (UnOp::Neg, _) => Js::prefix("-", &v),
            (UnOp::BitNot, Type::Int(kind)) => {
                let at = self.at(e.span);
                if kind.bits() == 64 {
                    if kind.signed() && fits_int32(v.range) {
                        return Js::prefix("~", &v).ranged(-1 - v.range.1, -1 - v.range.0);
                    }
                    let top = if kind.signed() { -1 } else { IntKind::max(*kind) };
                    let raw = Js::binary(&Js::int(top), "-", &v, prec::ADD).ranged(top - v.range.1, top - v.range.0);
                    let (raw, limits) = self.wrap(raw, *kind, false);
                    return self.check(raw, limits, &at);
                }
                let raw = Js::prefix("~", &v).ranged(-1 - v.range.1, -1 - v.range.0);
                self.wrap(raw, *kind, false).0
            }
            (UnOp::BitNot, _) => v.negated(),
        }
    }

    fn logic(&mut self, a: &Expr, b: &Expr, and: bool) -> Js {
        let left = self.expr(a);
        if self.is_hard(b) && !self.lazy {
            let slot = self.variable(&left.arg());
            self.line(&if and { format!("if ({slot}) {{") } else { format!("if (!{slot}) {{") });
            self.indent += 1;
            self.cx.names.open_scope();
            let right = self.expr(b);
            self.line(&format!("{slot} = {};", right.arg()));
            self.cx.names.close_scope();
            self.indent -= 1;
            self.line("}");
            return Js::atom(slot, Kind::Const);
        }
        let lazy = std::mem::replace(&mut self.lazy, true);
        let right = self.expr(b);
        self.lazy = lazy;
        let (op, p) = if and { ("&&", prec::AND) } else { ("||", prec::OR) };
        // Both operators are associative.
        let text = format!("{} {op} {}", left.at(p), right.at(p));
        Js::new(text, p, left.kind.max(right.kind).max(Kind::Pure))
    }

    pub fn cond(&mut self, c: &Expr, a: &Expr, b: &Expr, tail: Tail) -> Js {
        if let (ExprKind::Builtin(Builtin::DictHas, has), ExprKind::DictIndex(d, k)) = (&c.kind, &a.kind) {
            // `d[k] if k in d else b` with one lookup.
            let same = |a: &Expr, b: &Expr| matches!((&a.kind, &b.kind), (ExprKind::Local(a), ExprKind::Local(b)) if a == b);
            let plain = !matches!(self.ty(a.ty), Type::Optional(_)) && !self.cx.facts.is_mutable(a.ty);
            if plain && same(&has[0], d) && same(&has[1], k) && !self.is_hard(b) {
                let (d, k) = (self.expr(d), self.expr(k));
                let lazy = std::mem::replace(&mut self.lazy, true);
                let b = tail(self, b);
                self.lazy = lazy;
                self.cx.rt("$Dict");
                let found = Js::call(format!("{}.get({})", d.object(), k.arg()), Kind::Pure);
                return Js { range: self.cx.type_range(a.ty), ..Js::nullish(&found, &b) };
            }
        }
        let test = self.expr(c);
        // A literal, or known from the ranges of the variables.
        if let ("true" | "false", Kind::Const) = (test.text.as_str(), test.kind) {
            // `flags` does not know that there is no choice: statements only if it expects them.
            let lazy = self.lazy;
            self.lazy |= !self.is_hard(a) && !self.is_hard(b);
            let v = tail(self, if test.text == "true" { a } else { b });
            self.lazy = lazy;
            return v;
        }
        if (self.is_hard(a) || self.is_hard(b)) && !self.lazy {
            let slot = self.slot();
            let mut range: Option<Range> = None;
            self.line(&format!("if ({}) {{", test.text));
            for (i, e) in [a, b].into_iter().enumerate() {
                if i == 1 {
                    self.line("} else {");
                }
                self.indent += 1;
                self.cx.names.open_scope();
                let v = tail(self, e);
                self.line(&format!("{slot} = {};", v.arg()));
                self.cx.names.close_scope();
                self.indent -= 1;
                range = Some(range.map_or(v.range, |r| join_ranges(r, v.range)));
            }
            self.line("}");
            return Js { range: range.unwrap_or(ANY_INT), ..Js::atom(slot, Kind::Const) };
        }
        let lazy = std::mem::replace(&mut self.lazy, true);
        let x = tail(self, a);
        let y = tail(self, b);
        self.lazy = lazy;
        let kind = test.kind.max(x.kind).max(y.kind).max(Kind::Pure);
        // `x === null ? y : x`
        let same = |v: &Js| test.text == format!("{} === null", v.at(prec::EQ)) && v.kind <= Kind::Read;
        if same(&y) {
            return Js { range: join_ranges(x.range, y.range), ..Js::nullish(&y, &x) };
        }
        let text = format!("{} ? {} : {}", test.at(prec::NULLISH), x.arg(), y.arg());
        Js { range: join_ranges(x.range, y.range), ..Js::new(text, prec::ASSIGN + 1, kind) }
    }

    /// Recognises `{ t = a; t is none ? b : t }`, which sema makes of `a ?? b`.
    pub fn coalesce<'e>(&mut self, stmts: &'e [Stmt], v: &'e Expr) -> Option<(&'e Expr, &'e Expr)> {
        let ([Stmt { kind: StmtKind::Let(t, Some(a)), .. }], ExprKind::Cond(c, x, y)) = (stmts, &v.kind) else { return None };
        let is_t = |e: &Expr| {
            let mut e = e;
            loop {
                e = match &e.kind {
                    ExprKind::Local(l) => return l == t,
                    ExprKind::Unwrap { expr, .. } => expr,
                    ExprKind::Some(v) => v,
                    _ => return false,
                }
            }
        };
        let (b, same) = match &c.kind {
            ExprKind::IsNone(n) if is_t(n) => (x, y),
            ExprKind::Unary(UnOp::Not, n) if matches!(&n.kind, ExprKind::IsNone(n) if is_t(n)) => (y, x),
            _ => return None,
        };
        if !is_t(same) || self.facts.captured[t.0 as usize] || self.is_hard(b) || self.cx.facts.is_mutable(a.ty) {
            return None;
        }
        let mut used = false;
        crate::analysis::walk_expr(b, &mut |_| {}, &mut |e| used |= matches!(e.kind, ExprKind::Local(l) if l == *t));
        (!used).then_some((a, b))
    }

    pub fn block_expr(&mut self, stmts: &[Stmt], v: &Expr, tail: Tail) -> Js {
        if let Some((a, b)) = self.coalesce(stmts, v) {
            let a = self.expr(a);
            let lazy = std::mem::replace(&mut self.lazy, true);
            let b = self.expr(b);
            self.lazy = lazy;
            let range = join_ranges(a.range, b.range);
            return Js { range, ..Js::nullish(&a, &b) };
        }
        if !self.lazy {
            self.stmts(stmts);
            return tail(self, v);
        }
        let mut parts = vec![];
        for s in stmts {
            self.stmt_as_expr(s, &mut parts);
        }
        let v = tail(self, v);
        if parts.is_empty() {
            return v;
        }
        parts.push(v.arg());
        Js { range: v.range, ..Js::new(parts.join(", "), prec::COMMA, Kind::Effect) }
    }

    // --------------------------------------------------------------- lists

    /// An index needs no overflow check of its own: a sum that is too large is out of range anyway.
    pub fn index_value(&mut self, e: &Expr) -> Js {
        match &e.kind {
            ExprKind::Binary(op @ (BinOp::Add | BinOp::Sub), a, b) if self.ty(e.ty) == &Type::Int(IntKind::I64) => {
                let at = self.at(e.span);
                let (raw, _) = self.binary(*op, a, b, &at);
                Js { range: clamp(raw.range), ..raw }
            }
            _ => self.expr(e),
        }
    }

    /// Checked position for `list[...]`; `list` is evaluated again.
    pub fn checked_index(&mut self, list: &Js, index: &Js, at: &str) -> String {
        let ix = self.cx.rt("$ix");
        format!("{ix}({}, {}.length, {at})", index.arg(), list.object())
    }

    pub fn is_number(&self, ty: TypeId) -> bool {
        matches!(self.ty(ty), Type::Int(_) | Type::Float(_))
    }

    /// Whether the list is a variable that `FuncFacts::bytes` is about.
    pub fn is_bytes(&self, list: &Expr) -> bool {
        matches!(list.kind, ExprKind::Local(l) if self.facts.bytes[l.0 as usize])
    }

    /// `list[index]` as `read`, or a panic when nothing is there. V8 compiles `xs[i] ?? $at(...)` to
    /// the same code as `xs[i]` for numbers (but not for other elements).
    pub fn or_out_of_range(&mut self, read: &Js, list: &Js, index: &Js, at: &str) -> Js {
        let fail = self.cx.rt("$at");
        Js::nullish(read, &Js::call(format!("{fail}({}, {}, {at})", list.arg(), index.arg()), Kind::Panics))
    }

    /// Possible values of a variable, field or element.
    pub fn place_range(&self, place: &Expr) -> Range {
        let limits = self.cx.type_range(place.ty);
        match &place.kind {
            ExprKind::Local(l) => self.ranges[l.0 as usize],
            ExprKind::Global(g) => self.cx.ranges.global(*g, limits),
            ExprKind::Field(base, i) => self.cx.ranges.field(self.ty(base.ty), *i, limits),
            _ => limits,
        }
    }

    // --------------------------------------------------------------- numbers

    /// Applies the overflow check that `arith` asks for.
    pub fn check(&mut self, raw: Js, limits: Option<Range>, at: &str) -> Js {
        let Some(limits) = limits else { return raw };
        let check = self.cx.rt(if limits.0 == 0 { "$uint" } else { "$int" });
        let range = (raw.range.0.max(limits.0), raw.range.1.min(limits.1));
        let range = if range.0 <= range.1 { range } else { limits };
        let js = Js::call(format!("{check}({}, {at})", raw.arg()), raw.kind.max(Kind::Panics));
        let product = raw.product.clone();
        // Beyond this a 64-bit result would overflow too.
        let keep = limits.0 != 0 && raw.within((-(1 << 65), 1 << 65)) && raw.text.len() < 200;
        let raw = keep.then(|| Box::new(raw));
        Js { range, raw, product, ..js }
    }

    /// Brings the exact result `raw` into the range of `kind`: wraps small types, and tells the
    /// limits to check for 64-bit types. `zero`: the result may be -0.
    fn wrap(&mut self, raw: Js, kind: IntKind, zero: bool) -> (Js, Option<Range>) {
        let limits = int_limits(kind);
        if raw.within(limits) {
            if !zero {
                return (raw, None);
            }
            let range = raw.range;
            let raw = Js::binary(&raw, "+", &Js::int(0), prec::ADD);
            return (Js { range, ..raw }, None);
        }
        if kind.bits() == 64 {
            let range = raw.range;
            let product = raw.product.clone();
            let raw = if zero { Js { range, product, ..Js::binary(&raw, "+", &Js::int(0), prec::ADD) } } else { raw };
            return (raw, Some(limits));
        }
        let js = match kind {
            IntKind::I32 => Js::binary(&raw, "|", &Js::int(0), prec::BIT_OR),
            IntKind::U32 => Js::binary(&raw, ">>>", &Js::int(0), prec::SHIFT),
            IntKind::U8 => Js::binary(&raw, "&", &Js::int(255), prec::BIT_AND),
            IntKind::U16 => Js::binary(&raw, "&", &Js::int(65535), prec::BIT_AND),
            _ => {
                let bits = 32 - kind.bits();
                Js::binary(&Js::binary(&raw, "<<", &Js::int(bits as i128), prec::SHIFT), ">>", &Js::int(bits as i128), prec::SHIFT)
            }
        };
        (js.ranged(limits.0, limits.1), None)
    }

    fn binary(&mut self, op: BinOp, a: &Expr, b: &Expr, at: &str) -> (Js, Option<Range>) {
        // `len(s) == 0` needs no code point count.
        if op.is_comparison() {
            if let (ExprKind::Builtin(Builtin::StrLen, s), ExprKind::Int(0)) = (&a.kind, &b.kind) {
                let s = self.expr(&s[0]);
                return (Js::compare(&Js::call(format!("{}.length", s.object()), s.kind), op_text(op), &Js::int(0), true), None);
            }
        }
        let mut done = self.seq(&[a, b]);
        let (Some(y), Some(x)) = (done.pop(), done.pop()) else { return (Js::int(0), None) };
        self.arith(op, a.ty, &x, &y, at)
    }

    /// `a op b`. For 64-bit integers the result may come with limits that still have to be checked.
    pub fn arith(&mut self, op: BinOp, ty: TypeId, a: &Js, b: &Js, at: &str) -> (Js, Option<Range>) {
        if op.is_comparison() {
            let total = !matches!(self.ty(ty), Type::Float(_));
            if let Type::Int(kind) = self.ty(ty) {
                if let (Some(v), true) = (decided(op, a.range, b.range), a.kind.max(b.kind) <= Kind::Pure) {
                    return (Js::atom(v.to_string(), Kind::Const), None);
                }
                if *kind == IntKind::I64 {
                    // A sum that is not exact any more is still on the right side of an exact number.
                    // Results that native code cannot represent either stay errors.
                    let native = |x: &Js| x.within((IntKind::I64.min(), IntKind::I64.max()));
                    let (x, y) = match (&a.raw, &b.raw) {
                        (Some(a), _) if native(a) => (&**a, b),
                        (_, Some(b)) if native(b) => (a, &**b),
                        _ => (a, b),
                    };
                    return (Js::compare(x, op_text(op), y, total), None);
                }
            }
            return (Js::compare(a, op_text(op), b, total), None);
        }
        let relaxed = if self.ty(ty) == &Type::Int(IntKind::I64) { relax(op, a, b) } else { None };
        let exact = (a, b);
        let (a, b) = relaxed.as_ref().map_or((a, b), |(a, b)| (a, b));
        let plain = Js::binary(a, op_text(op), b, op_prec(op));
        match self.ty(ty) {
            Type::Int(kind) => self.int_arith(op, *kind, (a, b), exact, plain, at),
            Type::Float(kind) => {
                let js = match op {
                    // Exact for powers of two; the remainder helps with the others.
                    BinOp::FloorDiv if b.text.parse().is_ok_and(|b: f64| b.is_normal() && b.to_bits() << 12 == 0) => {
                        Js::call(format!("Math.floor({})", plain.text), plain.kind)
                    }
                    BinOp::FloorDiv => {
                        let div = self.cx.rt("$fdiv");
                        Js::call(format!("{div}({}, {})", a.arg(), b.arg()), plain.kind)
                    }
                    BinOp::Mod => {
                        let mod_ = self.cx.rt("$fmod");
                        Js::call(format!("{mod_}({}, {})", a.arg(), b.arg()), plain.kind)
                    }
                    _ => plain,
                };
                (if *kind == FloatKind::F32 { fround(js) } else { js }, None)
            }
            // `&`, `|` and `^` on bools.
            Type::Bool => match op {
                BinOp::BitXor => (Js::binary(a, "!==", b, prec::EQ), None),
                BinOp::BitAnd | BinOp::BitOr => (Js::binary(&plain, "===", &Js::int(1), prec::EQ), None),
                _ => (plain, None),
            },
            _ => (plain, None),
        }
    }

    /// `exact`: the operands with their own overflow checks, if these were dropped in `a` and `b`.
    fn int_arith(
        &mut self,
        op: BinOp,
        kind: IntKind,
        (a, b): (&Js, &Js),
        exact: (&Js, &Js),
        plain: Js,
        at: &str,
    ) -> (Js, Option<Range>) {
        let (x, y) = (a.range, b.range);
        // Known, and nothing is lost when it is not evaluated.
        let fixed = y.0 == y.1 && b.kind <= Kind::Pure;
        let wide = kind.bits() == 64;
        let limits = int_limits(kind);
        let helper = |fx: &mut Self, name: &'static str, with_at: bool| {
            let f = fx.cx.rt(name);
            let at = if with_at { format!(", {at}") } else { String::new() };
            let k = if with_at { Kind::Panics } else { Kind::Pure };
            Js::call(format!("{f}({}, {}{at})", a.arg(), b.arg()), plain.kind.max(k))
        };
        match op {
            BinOp::Add if x == (0, 0) && a.kind == Kind::Const => (exact.1.clone(), None),
            BinOp::Add | BinOp::Sub if y == (0, 0) && b.kind == Kind::Const => (exact.0.clone(), None),
            BinOp::Add => {
                let sum = |p: &Js, c: &Js| match &p.product {
                    Some(p) if p[2] == "0" && c.kind <= Kind::Pure => Some(Box::new([p[0].clone(), p[1].clone(), c.arg()])),
                    _ => None,
                };
                let (a, b) = exact;
                let product = if wide { sum(a, b).or_else(|| sum(b, a)) } else { None };
                self.wrap(Js { product, ..plain.ranged(x.0 + y.0, x.1 + y.1) }, kind, false)
            }
            BinOp::Sub => self.wrap(plain.ranged(x.0 - y.1, x.1 - y.0), kind, false),
            BinOp::Mul => {
                let by = i128::saturating_mul;
                let corners = [by(x.0, y.0), by(x.0, y.1), by(x.1, y.0), by(x.1, y.1)];
                let range = (corners.into_iter().min().unwrap_or(0), corners.into_iter().max().unwrap_or(0));
                if !wide && (range.0 < -MAX_SAFE || range.1 > MAX_SAFE) {
                    let js = Js::call(format!("Math.imul({}, {})", a.arg(), b.arg()), plain.kind).ranged(INT32.0, INT32.1);
                    return self.wrap(js, kind, false);
                }
                // 0 * -5 is -0 in JavaScript.
                let has_zero = |r: Range| r.0 <= 0 && r.1 >= 0;
                let zero = (has_zero(x) && y.0 < 0) || (has_zero(y) && x.0 < 0);
                let large = kind == IntKind::I64 && (range.0 < limits.0 || range.1 > limits.1);
                let product = (large && plain.text.len() < 200).then(|| Box::new([exact.0.arg(), exact.1.arg(), "0".to_string()]));
                self.wrap(Js { product, ..plain.ranged(range.0, range.1) }, kind, zero)
            }
            BinOp::FloorDiv => {
                let size = x.0.abs().max(x.1.abs());
                if y.0 <= 0 {
                    let range = if x.0 >= 0 && y.0 >= 0 { (0, x.1) } else { (-size, size) };
                    let js = helper(self, "$div", true).ranged(range.0, range.1);
                    return if wide { (js, None) } else { self.wrap(js, kind, false) };
                }
                let range = (x.0.div_euclid(if x.0 < 0 { y.0 } else { y.1 }), x.1.div_euclid(if x.1 < 0 { y.1 } else { y.0 }));
                if fixed && y.0 == 1 {
                    return (a.clone(), None);
                }
                let js = if fixed && (y.0 as u128).is_power_of_two() && fits_int32(x) && y.0 <= 1 << 30 {
                    Js::binary(a, ">>", &Js::int(y.0.trailing_zeros() as i128), prec::SHIFT)
                } else if x.0 >= 0 && fits_int32(x) {
                    Js::binary(&plain, "|", &Js::int(0), prec::BIT_OR)
                } else {
                    Js::call(format!("Math.floor({})", plain.text), plain.kind)
                };
                (js.ranged(range.0, range.1), None)
            }
            BinOp::Mod => {
                let range = (if y.0 < 0 { y.0 + 1 } else { 0 }, if y.1 > 0 { y.1 - 1 } else { 0 });
                if let Some(p) = &a.product {
                    // `(x * 1103515245 + 12345) % m`: only the remainder has to fit.
                    let js = self.remainder(p, &b.arg(), a.kind.max(b.kind), at);
                    return (js.ranged(range.0, range.1), None);
                }
                if x.0 >= 0 && y.0 > 0 {
                    return (plain.ranged(0, x.1.min(y.1 - 1)), None);
                }
                (helper(self, "$mod", true).ranged(range.0, range.1), None)
            }
            BinOp::BitAnd | BinOp::BitOr | BinOp::BitXor => {
                if let (BinOp::BitAnd, Some(p), true) = (op, &a.product, fixed && y.0 > 0 && y.0 & (y.0 + 1) == 0) {
                    // The low bits of a product, as in hash functions.
                    let js = self.remainder(p, &(y.0 + 1).to_string(), a.kind, at);
                    return (js.ranged(0, y.0), None);
                }
                // Smallest power of two with both numbers in `-p..p`.
                let largest = x.1.max(y.1).max(-(x.0 + 1)).max(-(y.0 + 1)).max(0);
                let power = 1i128 << (128 - (largest as u128).leading_zeros());
                let range = match op {
                    BinOp::BitAnd if x.0 >= 0 && y.0 >= 0 => (0, x.1.min(y.1)),
                    BinOp::BitAnd if x.0 >= 0 => (0, x.1),
                    BinOp::BitAnd if y.0 >= 0 => (0, y.1),
                    BinOp::BitOr | BinOp::BitXor if x.0 >= 0 && y.0 >= 0 => (0, power - 1),
                    BinOp::BitOr => (x.0.min(y.0), power - 1),
                    _ => (-power, power - 1),
                };
                if fits_int32(x) && fits_int32(y) {
                    return (plain.ranged(range.0, range.1), None);
                }
                let small = |r: Range, max: i128| r.0 >= 0 && r.1 <= max;
                let unsigned = |js: &Js| Js::binary(js, ">>>", &Js::int(0), prec::SHIFT).ranged(range.0, range.1);
                if op == BinOp::BitAnd {
                    // JavaScript drops the bits above 32 of the other operand, which do not matter.
                    if small(x, INT32.1) || small(y, INT32.1) {
                        return (plain.ranged(range.0, range.1), None);
                    }
                    let all = u32::MAX as i128;
                    if fixed && y.0 == all {
                        return (unsigned(a), None);
                    }
                    if small(x, all) || small(y, all) {
                        return (unsigned(&plain), None);
                    }
                }
                if !wide {
                    return (unsigned(&plain), None);
                }
                let name = match op {
                    BinOp::BitAnd => "$and",
                    BinOp::BitOr => "$or",
                    _ => "$xor",
                };
                // The result can be -2^53.
                let js = helper(self, name, false).ranged(range.0, range.1);
                self.wrap(js, kind, false)
            }
            BinOp::Shl => {
                let count = (fixed && y.0 >= 0).then_some(y.0);
                if let Some(n) = count {
                    if n >= kind.bits() as i128 && a.kind <= Kind::Pure {
                        return (Js::int(0), None);
                    }
                    if n < 31 {
                        let range = (x.0 << n, x.1 << n);
                        if fits_int32(range) && range.0 >= limits.0 && range.1 <= limits.1 {
                            return (plain.ranged(range.0, range.1), None);
                        }
                    }
                }
                if wide {
                    let name = if kind.signed() { "$shl" } else { "$shlu" };
                    return (helper(self, name, true).ranged(limits.0, limits.1), None);
                }
                let js = match count {
                    Some(n) if n < 32 => plain,
                    _ => helper(self, "$shl32", true),
                };
                self.wrap(js.ranged(INT32.0, INT32.1), kind, false)
            }
            BinOp::Shr => {
                let range = if x.0 >= 0 { (0, x.1) } else { (x.0, x.1.max(0)) };
                if fixed && y.0 >= 0 {
                    let n = y.0;
                    let shift = |v: i128| if n > 100 { if v < 0 { -1 } else { 0 } } else { v >> n };
                    let range = (shift(x.0), shift(x.1));
                    if fits_int32(x) {
                        return (Js::binary(a, ">>", &Js::int(n.min(31)), prec::SHIFT).ranged(range.0, range.1), None);
                    }
                    if !wide && !kind.signed() && n < 32 {
                        return (Js::binary(a, ">>>", b, prec::SHIFT).ranged(range.0, range.1), None);
                    }
                    if n <= 52 {
                        let divided = Js::binary(a, "/", &Js::int(1 << n), prec::MUL);
                        return (Js::call(format!("Math.floor({})", divided.text), plain.kind).ranged(range.0, range.1), None);
                    }
                }
                let name = match (wide, kind.signed()) {
                    (true, _) => "$shr",
                    (false, true) => "$shr32",
                    (false, false) => "$shru32",
                };
                (helper(self, name, true).ranged(range.0, range.1), None)
            }
            _ => (plain, None),
        }
    }

    /// Remainder of a product (plus something) that may need more than 53 bits.
    fn remainder(&mut self, product: &[String; 3], divisor: &str, kind: Kind, at: &str) -> Js {
        let f = self.cx.rt("$mulMod");
        let [a, b, c] = product;
        Js::call(format!("{f}({a}, {b}, {c}, {divisor}, {at})"), kind.max(Kind::Panics))
    }

    fn cast(&mut self, a: &Expr, e: &Expr) -> Js {
        let mut v = self.expr(a);
        let (from, to) = (self.ty(a.ty), self.ty(e.ty));
        let at = self.at(e.span);
        // What follows works with other limits.
        v.raw = None;
        let product = v.product.take();
        match (from, to) {
            // `u32(hash * 16777619)`
            (_, Type::Int(kind)) if product.is_some() && kind.bits() < 64 => {
                let product = product.unwrap_or_default();
                let low = self.remainder(&product, &(1i128 << kind.bits()).to_string(), v.kind, &at);
                self.wrap(low.ranged(0, (1 << kind.bits()) - 1), *kind, false).0
            }
            (Type::Bool, Type::Bool) => v,
            (_, Type::Bool) => Js::compare(&v, "!==", &Js::int(0), true),
            (Type::Bool, _) => Js::new(format!("{} ? 1 : 0", v.at(prec::NULLISH)), prec::ASSIGN + 1, v.kind.max(Kind::Pure)).ranged(0, 1),
            (Type::Int(_), Type::Int(kind)) => {
                let kind = *kind;
                let (raw, limits) = self.wrap(v, kind, false);
                self.check(raw, limits, &at)
            }
            (Type::Int(_), Type::Float(FloatKind::F32)) if v.range.0.abs().max(v.range.1.abs()) <= 1 << 24 => v,
            (Type::Int(_), Type::Float(FloatKind::F64)) => v,
            (_, Type::Float(FloatKind::F32)) => {
                if self.is_f32(a.ty) {
                    v
                } else {
                    fround(v)
                }
            }
            (Type::Float(_), Type::Int(kind)) => {
                let (lo, hi) = int_limits(*kind);
                let trunc = self.cx.rt("$trunc");
                Js::call(format!("{trunc}({}, {lo}, {hi})", v.arg()), v.kind.max(Kind::Pure)).ranged(lo, hi)
            }
            _ => v,
        }
    }

    // --------------------------------------------------------------- strings

    /// The parts written one after another.
    pub fn concat(&mut self, parts: &[&Expr]) -> Js {
        let mut flat = vec![];
        for p in parts {
            flatten(p, &mut flat);
        }
        let mut done: Vec<Js> = vec![];
        for (e, _) in &flat {
            self.before(e, &mut done);
            let js = self.expr(e);
            done.push(js);
        }
        let mut pieces: Vec<Piece> = vec![];
        for ((e, ty), js) in flat.iter().zip(done) {
            let text = match &e.kind {
                ExprKind::Str(s) => Some(js::template(s)),
                ExprKind::Int(v) if js.kind == Kind::Const => Some(v.to_string()),
                ExprKind::Bool(v) => Some(v.to_string()),
                _ => None,
            };
            match (text, pieces.last_mut()) {
                (Some(t), Some(Piece::Text(last))) => last.push_str(&t),
                (Some(t), _) => pieces.push(Piece::Text(t)),
                (None, _) => {
                    let js = if let Type::Float(_) = self.ty(*ty) { self.float_text(js, *ty) } else { js };
                    pieces.push(Piece::Value(js, *ty));
                }
            }
        }
        let is_str = |ty: &TypeId| *ty == TypeTable::STR || matches!(self.cx.p.types.get(*ty), Type::Float(_));
        match pieces.as_slice() {
            [] => return Js::atom("\"\"", Kind::Const),
            [Piece::Value(js, ty)] if is_str(ty) => return js.clone(),
            _ => {}
        }
        if pieces.iter().all(|p| matches!(p, Piece::Value(_, ty) if is_str(ty))) {
            let mut all = pieces.into_iter().filter_map(|p| if let Piece::Value(js, _) = p { Some(js) } else { None });
            let first = all.next().unwrap_or_else(|| Js::atom("\"\"", Kind::Const));
            return all.fold(first, |a, b| Js::binary(&a, "+", &b, prec::ADD));
        }
        let mut kind = Kind::Const;
        let mut text = String::from("`");
        for p in &pieces {
            match p {
                Piece::Text(t) => {
                    // `$` in front of `${` or `{`.
                    if text.ends_with('$') && t.starts_with('{') {
                        text.pop();
                        text.push_str("\\$");
                    }
                    text.push_str(t);
                }
                Piece::Value(js, _) => {
                    kind = kind.max(js.kind).max(Kind::Pure);
                    if text.ends_with('$') && !text.ends_with("\\$") {
                        text.pop();
                        text.push_str("\\$");
                    }
                    text.push_str(&format!("${{{}}}", js.text));
                }
            }
        }
        text.push('`');
        if kind == Kind::Const && !text.contains(['"', '$']) && !text.contains("\\`") {
            text = format!("\"{}\"", &text[1..text.len() - 1]);
        }
        Js::atom(text, kind)
    }

    fn float_text(&mut self, js: Js, ty: TypeId) -> Js {
        let f = self.cx.rt(if self.is_f32(ty) { "$float32" } else { "$float" });
        Js::call(format!("{f}({})", js.arg()), js.kind.max(Kind::Pure))
    }

    // -------------------------------------------------------------- builtins

    fn builtin(&mut self, b: Builtin, args: &[Expr], e: &Expr) -> Js {
        use Builtin::*;
        match b {
            StrConcat => return self.concat(&args.iter().collect::<Vec<_>>()),
            IntToStr | BoolToStr | FloatToStr => {
                let v = self.expr(&args[0]);
                if b == FloatToStr {
                    return self.float_text(v, args[0].ty);
                }
                return Js::call(format!("String({})", v.arg()), v.kind.max(Kind::Pure));
            }
            _ => {}
        }
        // Operands that a container keeps.
        let stored = match b {
            ListPush => 1,
            ListInsert => 2,
            SetAdd => 1,
            _ => usize::MAX,
        };
        let mut v: Vec<Js> = vec![];
        for (i, a) in args.iter().enumerate() {
            self.before(a, &mut v);
            let js = if i == stored { self.own(a, Dest::Store) } else { self.expr(a) };
            v.push(js);
        }
        let all = v.iter().map(|a| a.kind).max().unwrap_or(Kind::Const);
        let at = self.at(e.span);
        let range = builtin_range(b).unwrap_or_else(|| self.cx.type_range(e.ty));
        let elem = args.first().map(|a| self.cx.element(a.ty));
        let a0 = v.first().map(|a| a.arg()).unwrap_or_default();
        let o0 = v.first().map(|a| a.object()).unwrap_or_default();
        let rest = join(v.get(1..).unwrap_or_default());
        let list = join(&v);
        let pure = all.max(Kind::Pure);
        let read = all.max(Kind::Read);
        let panics = all.max(Kind::Panics);
        let call = |text: String, kind: Kind| Js { range, ..Js::call(text, kind) };
        // Runtime function with all operands.
        macro_rules! rt {
            ($name:expr, $kind:expr) => {{
                let f = self.cx.rt($name);
                call(format!("{f}({list})"), $kind)
            }};
        }
        // Runtime function that reports a position.
        macro_rules! rt_at {
            ($name:expr) => {{
                let f = self.cx.rt($name);
                call(format!("{f}({list}, {at})"), panics)
            }};
        }
        // Copies of containers whose elements are structs that somebody modifies in place.
        let copier = elem.filter(|t| self.cx.facts.touches(*t, &self.cx.facts.shared_changes)).map(|t| self.cx.copier(t));
        match b {
            StrConcat | IntToStr | BoolToStr | FloatToStr => v.swap_remove(0),
            StrLen => rt!("$len", pure),
            StrEq => Js::compare(&v[0], "===", &v[1], true),
            StrCmp => rt!("$compare", pure),
            StrIndex => rt_at!("$char"),
            StrSlice => rt!("$slice", pure),
            StrFind => rt!("$find", pure),
            StrRFind => rt!("$rfind", pure),
            StrReplace => rt!("$replace", pure),
            StrSplit => rt_at!("$split"),
            StrSplitWs => rt!("$words", pure),
            StrJoin if v[0].kind <= Kind::Read => call(format!("{}.join({a0})", v[1].object()), pure),
            StrJoin => rt!("$join", pure),
            StrUpper => rt!("$upper", pure),
            StrLower => rt!("$lower", pure),
            StrStrip => rt!("$strip", pure),
            StrStartsWith => call(format!("{o0}.startsWith({rest})"), pure),
            StrEndsWith => call(format!("{o0}.endsWith({rest})"), pure),
            StrRepeat => rt!("$repeat", panics),
            StrOrd => rt_at!("$ord"),
            StrChr => rt_at!("$chr"),
            StrOffEnd => call(format!("{o0}.length"), read),
            StrOffNext => rt!("$nextOffset", pure),
            StrOffChar => rt!("$charAtOffset", pure),
            StrParseInt => rt_at!("$parseInt"),
            StrParseFloat => rt!("$parseFloat", pure),
            FloatToFixed => rt!("$fixed", pure),

            ListLen => call(format!("{o0}.length"), read),
            ListPush => call(format!("{o0}.push({rest})"), Kind::Effect),
            ListPop => {
                let f = self.cx.rt("$pop");
                call(format!("{f}({a0}, {at})"), Kind::Effect)
            }
            ListInsert => call(format!("{o0}.splice({}, 0, {})", v[1].arg(), v[2].arg()), Kind::Effect),
            ListRemoveAt => {
                let f = self.cx.rt("$removeAt");
                call(format!("{f}({list}, {at})"), Kind::Effect)
            }
            ListClear => Js::new(format!("{o0}.length = 0"), prec::ASSIGN, Kind::Effect),
            ListSlice => match copier {
                Some(c) => call(format!("{o0}.slice({rest}).map({c})"), pure),
                None => call(format!("{o0}.slice({rest})"), pure),
            },
            ListConcat => match copier {
                Some(c) => call(format!("{o0}.concat({rest}).map({c})"), pure),
                None => call(format!("{o0}.concat({rest})"), pure),
            },
            ListExtend => {
                let f = self.cx.rt("$extend");
                let from = match copier {
                    Some(c) => format!("{}.map({c})", v[1].object()),
                    None => v[1].arg(),
                };
                call(format!("{f}({a0}, {from})"), Kind::Effect)
            }
            ListRepeat => {
                let f = self.cx.rt("$listRepeat");
                match copier {
                    Some(c) => call(format!("{f}({list}).map({c})"), panics),
                    None => call(format!("{f}({list})"), panics),
                }
            }
            ListCopy => match copier {
                Some(c) => call(format!("{o0}.map({c})"), pure),
                None => call(format!("{o0}.slice()"), pure),
            },
            ListReverse => call(format!("{o0}.reverse()"), Kind::Effect),
            ListSwap => rt!("$swap", Kind::Effect),
            // Arrays manage their own capacity.
            ListReserve => {
                if all == Kind::Effect {
                    Js::new(list, prec::COMMA, Kind::Effect)
                } else {
                    Js::atom("undefined", Kind::Const)
                }
            }

            DictLen | SetLen => call(format!("{o0}.size"), read),
            DictGet => call(format!("{o0}.get({rest})"), pure),
            DictHas | SetHas => call(format!("{o0}.has({rest})"), pure),
            DictRemove | SetRemove => call(format!("{o0}.remove({rest})"), Kind::Effect),
            DictClear | SetClear => call(format!("{o0}.clear()"), Kind::Effect),
            DictCopy => {
                let Type::Dict(_, value) = *self.ty(args[0].ty) else { return v.swap_remove(0) };
                let copy = self.cx.facts.touches(value, &self.cx.facts.shared_changes);
                let c = if copy { self.cx.copier(value) } else { String::new() };
                call(format!("{o0}.copy({c})"), pure)
            }
            SetCopy => call(format!("{o0}.copy()"), pure),
            DictNext | SetNext => call(format!("{o0}.next({rest})"), pure),
            DictKeyAt | SetAt => call(format!("{o0}.keys[{rest}]"), read),
            DictValueAt => call(format!("{o0}.vals[{rest}]"), read),
            SetAdd => call(format!("{o0}.add({rest})"), Kind::Effect),

            RefEq => Js::compare(&v[0], "===", &v[1], true),
            SameFn => {
                let same = self.cx.rt("$sameFn");
                call(format!("{same}({}, {})", v[0].text, v[1].text), Kind::Pure)
            }
            FnName => rt!("$fnName", pure),
            FnIsClass => rt!("$fnIsClass", pure),
            // Nothing here has other processes.
            FnId => Js::new("0", prec::ATOM, Kind::Pure),
            FnOf => Js::new("null", prec::ATOM, Kind::Pure),
            RefShared => Js::new("true", prec::ATOM, Kind::Pure),
            // The object stays alive for JavaScript's collector to decide about.
            WeakNew | WeakGet => v.swap_remove(0),
            ClassName => {
                self.cx.class_names = true;
                call(format!("{o0}.$name"), pure)
            }

            HashInt => rt!("$hashInt", pure),
            HashFloat => rt!("$hashFloat", pure),
            HashStr => rt!("$hashText", pure),
            HashRef => rt!("$hashRef", pure),
            HashFn => rt!("$hashFn", pure),
            RefId => rt!("$refId", pure),
            HashCombine => rt!("$hashCombine", pure),

            Sqrt | Sin | Cos | Tan | Asin | Acos | Atan | Atan2 | Sinh | Cosh | Tanh | Exp | Log | Log2 | Log10
            | Floor | Ceil | Trunc | Abs => {
                let name = format!("{b:?}").to_lowercase();
                self.rounded(call(format!("Math.{name}({list})"), pure), e.ty)
            }
            Pow => {
                let js = rt!("$pow", pure);
                self.rounded(js, e.ty)
            }
            RoundEven => rt!("$roundEven", pure),

            TimeNow => call("Date.now() / 1000".into(), Kind::Effect).with_prec(prec::MUL),
            TimeMono => call("performance.now() / 1000".into(), Kind::Effect).with_prec(prec::MUL),
            Sleep => rt!("$sleep", Kind::Effect),
            ReadLine => rt!("$readLine", Kind::Effect),
            ReadFile => rt!("$readFile", Kind::Effect),
            WriteFile => rt!("$writeFile", Kind::Effect),
            ReadBytes => rt!("$readBytes", Kind::Effect),
            WriteBytes => rt!("$writeBytes", Kind::Effect),
            FileExists => rt!("$fileExists", Kind::Effect),
            RemoveFile => rt!("$removeFile", Kind::Effect),
            MakeDir => rt!("$makeDir", Kind::Effect),
            ListDir => rt!("$listDir", Kind::Effect),
            FileError => rt!("$fileError", Kind::Effect),
            Args => rt!("$args", Kind::Effect),
            Env => rt!("$env", Kind::Effect),
            Entropy => rt!("$entropy", Kind::Effect),
            Exit => rt!("$exit", Kind::Effect),
            SiteSet => {
                let site = self.cx.rt("$site");
                call(format!("{site}.at = {list}"), Kind::Effect)
            }
            SiteRaise => rt!("$raising", Kind::Effect),
            SiteOf => rt!("$raisedAt", Kind::Effect),
            SiteAt => rt!("$siteAt", Kind::Effect),
            Panic => {
                let f = self.cx.rt("$panic");
                call(format!("{f}({list}, {at})"), Kind::Effect)
            }
        }
    }

    fn rounded(&self, js: Js, ty: TypeId) -> Js {
        if self.is_f32(ty) {
            fround(js)
        } else {
            js
        }
    }
}

/// Range that `int` operations of a type must stay in.
pub fn int_limits(kind: IntKind) -> Range {
    (kind.min().max(-MAX_SAFE), kind.max().min(MAX_SAFE))
}

/// The position can be used first and checked afterwards.
pub fn quick_index(index: &Js) -> bool {
    index.range.0 >= 0 && index.kind <= Kind::Pure
}

/// Result of a comparison that is the same for all possible values.
fn decided(op: BinOp, a: Range, b: Range) -> Option<bool> {
    let (less, more) = (a.1 < b.0, a.0 > b.1);
    match op {
        BinOp::Eq if less || more => Some(false),
        BinOp::Ne if less || more => Some(true),
        BinOp::Lt if less => Some(true),
        BinOp::Lt if a.0 >= b.1 => Some(false),
        BinOp::Le if a.1 <= b.0 => Some(true),
        BinOp::Le if more => Some(false),
        BinOp::Gt if more => Some(true),
        BinOp::Gt if a.1 <= b.0 => Some(false),
        BinOp::Ge if a.0 >= b.1 => Some(true),
        BinOp::Ge if less => Some(false),
        _ => None,
    }
}

/// Operands of `+`, `-` and `*` without their own overflow checks, where an operand that is too
/// large always makes the result too large as well, so that checking the result is enough.
pub fn relax(op: BinOp, a: &Js, b: &Js) -> Option<(Js, Js)> {
    let (high, low) = (|r: Range| r.1 > MAX_SAFE, |r: Range| r.0 < -MAX_SAFE);
    let drop = |x: &Js, other: Range| -> Option<Js> {
        let raw = x.raw.as_ref()?;
        let fine = match op {
            BinOp::Add => (!high(raw.range) || other.0 >= 0) && (!low(raw.range) || other.1 <= 0),
            BinOp::Mul => other.0 >= 1 || other.1 <= -1,
            _ => false,
        };
        fine.then(|| Js { product: x.product.clone(), ..(**raw).clone() })
    };
    let (x, y) = match op {
        // a - b = a + (-b)
        BinOp::Sub => {
            let r = a.raw.as_ref().filter(|r| (!high(r.range) || b.range.1 <= 0) && (!low(r.range) || b.range.0 >= 0));
            let s = b.raw.as_ref().filter(|r| (!high(r.range) || a.range.1 <= 0) && (!low(r.range) || a.range.0 >= 0));
            (r.map(|r| (**r).clone()), s.map(|s| (**s).clone()))
        }
        _ => (drop(a, b.range), drop(b, a.range)),
    };
    if x.is_none() && y.is_none() {
        return None;
    }
    Some((x.unwrap_or_else(|| a.clone()), y.unwrap_or_else(|| b.clone())))
}

fn clamp(r: Range) -> Range {
    (r.0.clamp(-MAX_SAFE, MAX_SAFE), r.1.clamp(-MAX_SAFE, MAX_SAFE))
}

fn join_ranges(a: Range, b: Range) -> Range {
    (a.0.min(b.0), a.1.max(b.1))
}

fn fround(js: Js) -> Js {
    if js.kind == Kind::Const && js.text.parse::<f64>().is_ok_and(|v| v as f32 as f64 == v) {
        return js;
    }
    Js::call(format!("Math.fround({})", js.arg()), js.kind.max(Kind::Pure))
}

fn join(list: &[Js]) -> String {
    list.iter().map(Js::arg).collect::<Vec<_>>().join(", ")
}

/// Takes nested concatenations and conversions apart; a number inside a template literal is written
/// like `IntToStr` writes it.
fn flatten<'e>(e: &'e Expr, out: &mut Vec<(&'e Expr, TypeId)>) {
    match &e.kind {
        ExprKind::Builtin(Builtin::StrConcat, parts) => parts.iter().for_each(|p| flatten(p, out)),
        ExprKind::Builtin(Builtin::IntToStr | Builtin::BoolToStr | Builtin::FloatToStr, v) => out.push((&v[0], v[0].ty)),
        _ => out.push((e, e.ty)),
    }
}
