//! Values on their way to another process: what `std/_process.wr` cannot say about a type itself.
//!
//! The module writes a value as bytes (`_Out`) and makes an equal one from them (`_In`). Here are the parts of
//! tuples, structs, enums and objects, the class of an object among the subclasses of its static type, and which
//! types cannot leave the process at all.
//!
//! All objects of one family of classes are written and read by the same code, not by a function for every class:
//! there are more than sixty classes of errors.

use super::calls::{Av, CallArg};
use super::exprs::*;
use super::*;
use wear_ir::{BinOp, Builtin, IntKind};

/// Classes of the library whose objects stand for something that the system gave to this process, or for code that is
/// running. They can be neither copied nor sent.
const BOUND: [&str; 19] = [
    "File", "BinaryFile", "iter", "__Steps", "__Context", "__Passing", "Process", "Pool", "ThreadPool", "AsyncResult", "IMapIterator", "Queue", "Connection", "Lock", "Future", "Team", "_Channel",
    "ProcessPoolExecutor", "ThreadPoolExecutor",
];

/// A class below the static type of an object.
struct Member {
    ty: Ty,
    /// The number of its fields that belong to a class before it.
    known: usize,
}

fn stmt(kind: TS, span: Span) -> TStmt {
    TStmt { kind, span }
}

fn nothing(span: Span) -> TExpr {
    TExpr::new(TK::Zero, UNIT, span)
}

impl<'a> Checker<'a> {
    /// A type inside `ty` whose values cannot be sent. Subclasses are not asked.
    fn unsendable(&mut self, ty: Ty, seen: &mut Vec<Ty>) -> Option<Ty> {
        let ty = self.concrete(ty);
        if seen.contains(&ty) {
            return None;
        }
        seen.push(ty);
        let parts = match self.t.get(ty) {
            TyK::List(t) | TyK::Set(t) | TyK::Optional(t) | TyK::Weak(t) => vec![t],
            TyK::Dict(k, v) => vec![k, v],
            TyK::Tuple(ts) => ts.to_vec(),
            TyK::Nom(d, _) => {
                let decl = self.d.ty(d);
                if self.is_std_mod(decl.module) && BOUND.contains(&&*decl.name) {
                    return Some(ty);
                }
                if decl.kind == TypeKind::Enum { self.payload_types(ty) } else { self.fields(ty).into_iter().map(|f| f.1).collect() }
            }
            TyK::Step(_) | TyK::Ptr | TyK::JsVal => return Some(ty),
            _ => return None,
        };
        let base = self.base_type(ty);
        base.into_iter().chain(parts).find_map(|t| self.unsendable(t, seen))
    }

    /// Is `ty` one of the classes `BOUND` or below one?
    pub(super) fn is_bound(&mut self, ty: Ty) -> bool {
        let mut at = Some(self.concrete(ty));
        while let Some(t) = at {
            if matches!(self.t.get(t), TyK::Nom(d, _) if self.is_std_mod(self.d.ty(d).module) && BOUND.contains(&&*self.d.ty(d).name)) {
                return true;
            }
            at = self.base_type(t);
        }
        false
    }

    pub(super) fn is_sendable(&mut self, ty: Ty) -> bool {
        self.unsendable(ty, &mut vec![]).is_none()
    }

    /// `__sendable(x)`: reports a type that cannot be sent; nothing happens in the program.
    pub(super) fn check_sendable(&mut self, x: TExpr, span: Span) -> TExpr {
        if let Some(t) = self.unsendable(x.ty, &mut vec![]) {
            let shown = self.show(t);
            self.err(
                span,
                format!("a value of type `{shown}` cannot be sent to another process"),
                format!("nilai bertipe `{shown}` tidak bisa dikirim ke proses lain"),
            );
        }
        nothing(span)
    }

    /// The classes below `ty` with the same type arguments, those nearest to `ty` first.
    pub(super) fn classes_below(&mut self, ty: Ty) -> Vec<Ty> {
        let TyK::Nom(d, args) = self.t.get(ty) else { return vec![] };
        let ty = self.t.zonk(ty);
        let (mut below, mut todo) = (vec![], self.d.ty(d).children.clone());
        while let Some(c) = todo.pop() {
            todo.extend(self.d.ty(c).children.iter());
            let own: &[Ty] = if self.d.ty(c).generics.is_empty() { &[] } else { &args };
            if own.len() != self.d.ty(c).generics.len() {
                continue;
            }
            let t = self.t.mk(TyK::Nom(c, own.into()));
            let mut up = Some(t);
            while let Some(b) = up.map(|b| self.t.zonk(b)).filter(|b| *b != ty) {
                up = self.base_type(b);
            }
            if up.is_some() {
                below.push(t);
            }
        }
        below
    }

    /// Of a class whose fields have no types yet there is no object either.
    pub(super) fn has_objects(&mut self, class: Ty) -> bool {
        self.fields(class).into_iter().all(|f| !self.t.has_vars(f.1))
    }

    /// The classes below `ty` whose objects can be sent, a class before those below it.
    fn family(&mut self, ty: Ty) -> Vec<Member> {
        let mut out: Vec<Member> = vec![];
        for t in self.classes_below(ty) {
            if !self.has_objects(t) || self.unsendable(t, &mut vec![]).is_some() {
                continue;
            }
            let mut above = self.base_type(t);
            while let Some(b) = above.map(|b| self.t.zonk(b)).filter(|b| *b != ty && !out.iter().any(|m| m.ty == *b)) {
                above = self.base_type(b);
            }
            let known = self.fields(above.unwrap_or(ty)).len();
            out.push(Member { ty: t, known });
        }
        out
    }

    fn root_class(&mut self, ty: Ty) -> Ty {
        let mut ty = self.t.zonk(ty);
        while let Some(b) = self.base_type(ty) {
            ty = self.t.zonk(b);
        }
        ty
    }

    /// The fields of a class or struct with their types.
    fn known_fields(&mut self, ty: Ty, span: Span) -> Vec<(Name, Ty)> {
        let fields = self.fields(ty);
        if !fields.iter().any(|f| self.t.has_vars(f.1)) {
            return fields;
        }
        self.infer_fields(ty, span);
        let fields = self.fields(ty);
        if let Some(open) = fields.iter().find(|f| self.t.open_var(f.1).is_some()) {
            self.put_off(open.1, span);
        }
        fields
    }

    /// `w.method(x)`
    fn send_as(&mut self, method: &str, x: TExpr, w: &TExpr, span: Span) -> TStmt {
        stmt(TS::Expr(self.method_call_typed(w.clone(), method, vec![x], span)), span)
    }

    fn send_part(&mut self, x: TExpr, w: &TExpr, span: Span) -> TStmt {
        self.send_as("put", x, w, span)
    }

    fn send_number(&mut self, n: TExpr, w: &TExpr, span: Span) -> TStmt {
        self.send_as("tag", n, w, span)
    }

    /// `r.get()` as a value of type `ty`
    fn receive_part(&mut self, r: &TExpr, ty: Ty, span: Span) -> TExpr {
        self.receive_as("get", vec![], r, ty, span)
    }

    /// `r.method(args)` as a value of type `ty`
    fn receive_as(&mut self, method: &str, args: Vec<TExpr>, r: &TExpr, ty: Ty, span: Span) -> TExpr {
        let args = args.into_iter().map(|a| CallArg { name: None, value: Av::T(a) }).collect();
        let x = self.method_call(r.clone(), method, span, args, Some(ty), span);
        self.coerce(x, ty, &Why::Value)
    }

    /// A field as a value: a weak reference gives the object.
    fn sent_field(&mut self, x: &TExpr, i: usize, t: Ty, span: Span) -> TExpr {
        let place = TExpr::new(TK::Field(x.clone().boxed(), i as u32), t, span);
        match self.t.get(t) {
            TyK::Weak(c) => {
                let ty = self.t.optional(c);
                TExpr::new(TK::WeakRead(place.boxed()), ty, span)
            }
            _ => place,
        }
    }

    fn received_field(&mut self, r: &TExpr, t: Ty, span: Span) -> TExpr {
        match self.t.get(t) {
            TyK::Weak(c) => {
                let ty = self.t.optional(c);
                let x = self.receive_part(r, ty, span);
                TExpr::new(TK::WeakMake(x.boxed()), t, span)
            }
            _ => self.receive_part(r, t, span),
        }
    }

    /// `__send(x, w)`: calls the method of `w` for the type of `x`, and `w.put(part)` for every part of a tuple, struct,
    /// enum, optional or object. `w.tag(n)` says which of several it is, `w.is_new(x)` whether an object has not been
    /// written before.
    pub(super) fn send(&mut self, x: TExpr, w: TExpr, span: Span) -> TExpr {
        let ty = self.concrete(x.ty);
        if self.t.has_vars(ty) && self.put_off(ty, span) {
            return TExpr { ty: UNIT, ..TExpr::error(span) };
        }
        let (mut out, x) = self.hoist(TExpr { ty, ..x }, "x");
        let (more, w) = self.hoist(w, "w");
        out.extend(more);
        let part = |kind: TK, t: Ty| TExpr::new(kind, t, span);
        match self.t.get(ty) {
            TyK::Optional(t) => {
                let no = vec![self.send_number(int_lit(0, span), &w, span)];
                let yes = vec![self.send_number(int_lit(1, span), &w, span), self.send_part(unwrap(x.clone(), t, false), &w, span)];
                out.push(stmt(TS::If(is_none(x), no, yes), span));
            }
            TyK::Tuple(ts) => {
                for (i, t) in ts.iter().enumerate() {
                    out.push(self.send_part(part(TK::TupleField(x.clone().boxed(), i as u32), *t), &w, span));
                }
            }
            TyK::Func(..) => {
                let id = builtin(Builtin::FnId, vec![x], INT, span);
                out.push(self.send_as("function", id, &w, span));
            }
            TyK::Nom(d, _) => match self.d.ty(d).kind {
                TypeKind::Class => self.send_object(x, &w, &mut out, span),
                TypeKind::Struct => {
                    for (i, (_, t)) in self.known_fields(ty, span).into_iter().enumerate() {
                        let value = self.sent_field(&x, i, t, span);
                        out.push(self.send_part(value, &w, span));
                    }
                }
                TypeKind::Enum => {
                    let (make, tag) = self.temp("tag", part(TK::EnumTag(x.clone().boxed()), INT));
                    out.push(make);
                    out.push(self.send_number(tag.clone(), &w, span));
                    for i in 0..self.d.ty(d).variants.len() {
                        let mut parts = vec![];
                        for (k, t) in self.variant_fields(ty, i).into_iter().enumerate() {
                            parts.push(self.send_part(part(TK::EnumField(x.clone().boxed(), i as u32, k as u32), t), &w, span));
                        }
                        if !parts.is_empty() {
                            let test = part(TK::Binary(BinOp::Eq, tag.clone().boxed(), int_lit(i as i128, span).boxed()), BOOL);
                            out.push(stmt(TS::If(test, parts, vec![]), span));
                        }
                    }
                }
            },
            TyK::Int(k) => {
                let n = part(TK::Cast(x.boxed()), INT);
                out.push(self.send_as(if k == IntKind::U8 { "byte" } else { "tag" }, n, &w, span));
            }
            TyK::Bool => out.push(self.send_number(part(TK::Cast(x.boxed()), INT), &w, span)),
            TyK::Float(_) => out.push(self.send_as("number", part(TK::Cast(x.boxed()), FLOAT), &w, span)),
            TyK::Str => out.push(self.send_as("text", x, &w, span)),
            TyK::List(_) => out.push(self.send_as("items", x, &w, span)),
            TyK::Dict(..) => out.push(self.send_as("pairs", x, &w, span)),
            TyK::Set(_) => out.push(self.send_as("members", x, &w, span)),
            // Nothing to say: there is only one value.
            _ => {}
        }
        block(out, nothing(span))
    }

    /// The number of the class, whether the object is new, the fields of the static type and those that subclasses add.
    fn send_object(&mut self, x: TExpr, w: &TExpr, out: &mut TBlock, span: Span) {
        let below = self.family(x.ty);
        let is = |t: Ty| TExpr::new(TK::IsInstance(x.clone().boxed(), t), BOOL, span);
        let mut tag = int_lit(0, span);
        for (i, t) in below.iter().enumerate() {
            tag = TExpr::new(TK::Cond(is(t.ty).boxed(), int_lit(i as i128 + 1, span).boxed(), tag.boxed()), INT, span);
        }
        for t in self.classes_below(x.ty) {
            if self.unsendable(t, &mut vec![]).is_some() {
                let sub = TExpr::new(TK::Downcast(x.clone().boxed()), t, span);
                out.push(stmt(TS::If(is(t), vec![self.send_as("refuse", sub, w, span)], vec![]), span));
            }
        }
        out.push(self.send_number(tag, w, span));
        let mut parts = self.send_fields(&x, 0, w, span);
        for t in below {
            let sub = TExpr::new(TK::Downcast(x.clone().boxed()), t.ty, span);
            let more = self.send_fields(&sub, t.known, w, span);
            if !more.is_empty() {
                parts.push(stmt(TS::If(is(t.ty), more, vec![]), span));
            }
        }
        let root = self.root_class(x.ty);
        let root = self.upcast_to(x, root);
        let is_new = self.method_call_typed(w.clone(), "is_new", vec![root], span);
        out.push(stmt(TS::If(is_new, parts, vec![]), span));
    }

    /// The fields of a class from number `from` on.
    fn send_fields(&mut self, x: &TExpr, from: usize, w: &TExpr, span: Span) -> TBlock {
        let mut out = vec![];
        for (i, (_, t)) in self.known_fields(x.ty, span).into_iter().enumerate().skip(from) {
            let value = self.sent_field(x, i, t, span);
            out.push(self.send_part(value, w, span));
        }
        out
    }

    /// `__receive(r)`: the counterpart of `__send`. The type of the result comes from where it is used.
    pub(super) fn receive(&mut self, r: TExpr, want: Option<Ty>, span: Span) -> TExpr {
        // Nothing ever tells the type of the elements of `[]`; there will be none.
        let ty = want.unwrap_or_else(|| self.open(span, 0));
        let ty = self.concrete(ty);
        if self.t.has_vars(ty) && self.put_off(ty, span) {
            return TExpr { ty, ..TExpr::error(span) };
        }
        let (mut out, r) = self.hoist(r, "r");
        let part = |kind: TK, t: Ty| TExpr::new(kind, t, span);
        let tag = |s: &mut Self| s.method_call_typed(r.clone(), "tag", vec![], span);
        let value = match self.t.get(ty) {
            TyK::Str => self.method_call_typed(r.clone(), "text", vec![], span),
            TyK::Float(_) => {
                let x = self.method_call_typed(r.clone(), "number", vec![], span);
                part(TK::Cast(x.boxed()), ty)
            }
            TyK::Int(IntKind::U8) => part(TK::Cast(self.method_call_typed(r.clone(), "byte", vec![], span).boxed()), ty),
            TyK::Int(_) => part(TK::Cast(tag(self).boxed()), ty),
            TyK::Bool => part(TK::Binary(BinOp::Ne, tag(self).boxed(), int_lit(0, span).boxed()), BOOL),
            TyK::List(_) => self.receive_as("items", vec![], &r, ty, span),
            TyK::Dict(..) => self.receive_as("pairs", vec![], &r, ty, span),
            TyK::Set(_) => self.receive_as("members", vec![], &r, ty, span),
            TyK::Optional(t) => {
                let test = part(TK::Binary(BinOp::Eq, tag(self).boxed(), int_lit(0, span).boxed()), BOOL);
                let x = self.receive_part(&r, t, span);
                let x = self.coerce(x, ty, &Why::Value);
                part(TK::Cond(test.boxed(), part(TK::None, ty).boxed(), x.boxed()), ty)
            }
            TyK::Tuple(ts) => {
                let parts = ts.iter().map(|t| self.receive_part(&r, *t, span)).collect();
                let parts = self.in_order(parts, &mut out);
                part(TK::TupleLit(parts), ty)
            }
            TyK::Func(..) => builtin(Builtin::FnOf, vec![tag(self)], ty, span),
            TyK::Nom(d, _) => match self.d.ty(d).kind {
                TypeKind::Class => self.receive_object(&r, ty, &mut out, span),
                TypeKind::Struct => {
                    let fields = self.known_fields(ty, span);
                    let parts = fields.into_iter().map(|(_, t)| self.received_field(&r, t, span)).collect();
                    let parts = self.in_order(parts, &mut out);
                    part(TK::StructLit(parts), ty)
                }
                TypeKind::Enum => {
                    let (make, tag) = {
                        let t = tag(self);
                        self.temp("tag", t)
                    };
                    out.push(make);
                    let mut x: Option<TExpr> = None;
                    for i in (0..self.d.ty(d).variants.len()).rev() {
                        let mut first = vec![];
                        let parts = self.variant_fields(ty, i).into_iter().map(|t| self.receive_part(&r, t, span)).collect();
                        let parts = self.in_order(parts, &mut first);
                        let new = block(first, part(TK::EnumLit(i as u32, parts), ty));
                        x = Some(match x {
                            Some(other) => {
                                let test = part(TK::Binary(BinOp::Eq, tag.clone().boxed(), int_lit(i as i128, span).boxed()), BOOL);
                                part(TK::Cond(test.boxed(), new.boxed(), other.boxed()), ty)
                            }
                            None => new,
                        });
                    }
                    x.unwrap_or_else(|| part(TK::Zero, ty))
                }
            },
            _ => part(TK::Zero, ty),
        };
        block(out, value)
    }

    /// The parts of one value arrive in their order, whatever the order in which the program asks for arguments.
    fn in_order(&mut self, parts: Vec<TExpr>, out: &mut TBlock) -> Vec<TExpr> {
        let keep = |p| {
            let (make, value) = self.temp("part", p);
            out.push(make);
            value
        };
        parts.into_iter().map(keep).collect()
    }

    /// The object is made first and can be met again while its fields are read.
    fn receive_object(&mut self, r: &TExpr, ty: Ty, out: &mut TBlock, span: Span) -> TExpr {
        let below = self.family(ty);
        let root = self.root_class(ty);
        let tag = self.method_call_typed(r.clone(), "tag", vec![], span);
        let (make, class) = self.temp("class", tag);
        out.push(make);
        let tag = self.method_call_typed(r.clone(), "tag", vec![], span);
        let (make, how) = self.temp("how", tag);
        out.push(make);
        let test = |op: BinOp, a: &TExpr, n: usize| TExpr::new(TK::Binary(op, a.clone().boxed(), int_lit(n as i128, span).boxed()), BOOL, span);
        let mut new = TExpr::new(TK::New, ty, span);
        for (i, t) in below.iter().enumerate() {
            let other = self.upcast_to(TExpr::new(TK::New, t.ty, span), ty);
            new = TExpr::new(TK::Cond(test(BinOp::Eq, &class, i + 1).boxed(), other.boxed(), new.boxed()), ty, span);
        }
        let old = self.receive_as("again", vec![how.clone()], r, root, span);
        let old = if root == ty { old } else { TExpr::new(TK::Downcast(old.boxed()), ty, span) };
        let is_old = test(BinOp::Gt, &how, 1);
        let (make, x) = self.temp("x", TExpr::new(TK::Cond(is_old.clone().boxed(), old.boxed(), new.boxed()), ty, span));
        out.push(make);
        let whole = self.upcast_to(x.clone(), root);
        let mut fill = vec![stmt(TS::Expr(self.method_call_typed(r.clone(), "keep", vec![whole, how], span)), span)];
        fill.extend(self.receive_fields(&x, 0, r, span));
        for t in below {
            let sub = TExpr::new(TK::Downcast(x.clone().boxed()), t.ty, span);
            let more = self.receive_fields(&sub, t.known, r, span);
            if !more.is_empty() {
                fill.push(stmt(TS::If(TExpr::new(TK::IsInstance(x.clone().boxed(), t.ty), BOOL, span), more, vec![]), span));
            }
        }
        out.push(stmt(TS::If(is_old, vec![], fill), span));
        x
    }

    fn receive_fields(&mut self, x: &TExpr, from: usize, r: &TExpr, span: Span) -> TBlock {
        let mut out = vec![];
        for (i, (_, t)) in self.known_fields(x.ty, span).into_iter().enumerate().skip(from) {
            let value = self.received_field(r, t, span);
            let place = TExpr::new(TK::Field(x.clone().boxed(), i as u32), t, span);
            out.push(stmt(TS::Assign(place, value), span));
        }
        out
    }
}
