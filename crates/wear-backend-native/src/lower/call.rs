//! Calls of functions, methods, function values and foreign functions.

use super::func::{After, Ctx, Held, Lower, Mode};
use super::place::{shape_root, Place, Shape};
use super::val::{Own, Regs, Val, Xs, X};
use crate::layout::{Layout, Leaf};
use crate::mir::{Class, Slot};
use crate::mir::*;
use crate::rt::Rt;
use wear_backend_c::effects::{self, Sum};
use wear_ir::*;

/// Where the result of a call is.
pub enum Got {
    Regs(Xs),
    /// Too many leaves for the registers.
    Mem(Slot),
}

/// The same bytes without floats, which would be compared as numbers.
fn raw(l: &Layout) -> Layout {
    let bits = |k: Kind| match k {
        Kind::F32 => Kind::U32,
        Kind::F64 => Kind::I64,
        k => k,
    };
    Layout { leaves: l.leaves.iter().map(|l| Leaf { kind: bits(l.kind), ..*l }).collect(), ..*l }
}

impl<'a> Lower<'a> {
    /// The leaves of the arguments in order. Owned ones belong to the callee from now on.
    fn pass(&mut self, vals: &[Val]) -> Vec<Arg> {
        let mut args = Vec::with_capacity(vals.len() + 1);
        for v in vals {
            for x in self.take(v).iter() {
                args.push(self.o.arg(*x));
            }
        }
        args
    }

    fn emit(&mut self, to: Callee, mut args: Vec<Arg>, ty: TypeId) -> Got {
        let l = self.layout(ty);
        if self.u.is_big(ty) {
            let s = self.o.b.temp_slot(l.size);
            args.insert(0, Arg::Lea(Addr::slot(s, 0)));
            self.o.b.call(to, args, vec![], false);
            return Got::Mem(s);
        }
        let rets: Vec<V> = l.leaves.iter().map(|l| self.o.b.v(l.kind.class())).collect();
        self.o.b.call(to, args, rets.clone(), false);
        Got::Regs(rets.into_iter().map(X::V).collect())
    }

    /// Value of a call: fresh registers, owned if it is a reference.
    fn got(&mut self, got: Got, ty: TypeId, raises: bool, vals: &[Val]) -> Val {
        if raises {
            self.check_raise();
        }
        let x = match got {
            Got::Regs(x) => x,
            Got::Mem(s) => {
                let l = self.layout(ty);
                self.o.load(&l, Addr::slot(s, 0), Mem::Slot)
            }
        };
        self.release_all_holds(vals);
        Val::new(ty, x, if self.is_rc(ty) { Own::Owned } else { Own::None })
    }

    /// Calls the function and returns its result, or jumps to it when nothing is left to do after it.
    fn finish_call(&mut self, tail: bool, to: Callee, vals: &[Val], ty: TypeId, raises: bool) -> Val {
        let args = self.pass(vals);
        if tail && self.is_tail(&args, ty, vals) {
            self.o.b.term(Term::TailCall(Box::new(Call { to, args, rets: vec![], cold: false })));
            self.dead = true;
            return self.nothing(ty);
        }
        let got = self.emit(to, args, ty);
        self.got(got, ty, raises, vals)
    }

    /// `return f(...)`: nothing has to be released, and no argument is in our frame.
    fn is_tail(&self, args: &[Arg], ty: TypeId, vals: &[Val]) -> bool {
        let floats = args.iter().filter(|a| matches!(a, Arg::V(v) if self.o.b.f.regs[v.0 as usize] == Class::Float)).count();
        self.live.is_empty()
            && self.handlers.len() == 1
            && !self.ctxs.iter().any(|c| matches!(c, Ctx::Finally { .. }))
            && self.result.is_none()
            && !self.u.is_big(ty)
            && vals.iter().all(|v| v.holds.is_empty())
            && !args.iter().any(|a| matches!(a, Arg::Lea(Addr { base: Base::Slot(_), .. })))
            && floats <= 8
            && args.len() - floats <= 6
    }

    pub fn call(&mut self, e: &'a Expr, id: FuncId, args: &'a [Expr]) -> Val {
        let tail = std::mem::take(&mut self.tail);
        let callee = &self.u.p.funcs[id.0 as usize];
        let to = Callee::Sym(Sym::Fun(id.0));
        let sum = &self.u.fx.sums[id.0 as usize];
        let owned = &self.u.owned[id.0 as usize];
        let mode = |i: usize| if owned.contains(i) { Mode::Own } else { Mode::Read };
        if !callee.self_inout {
            let items: Vec<_> = args.iter().enumerate().map(|(i, a)| (a, mode(i))).collect();
            let vals = self.seq(&items, After { sum: Some(sum), ..After::default() });
            return self.finish_call(tail, to, &vals, e.ty, callee.raises);
        }
        // The first argument is a place that the method updates.
        let mut items = vec![];
        let shape = self.shape(&args[0], &mut items);
        let subs = items.len();
        items.extend(args.iter().enumerate().skip(1).map(|(i, a)| (a, mode(i))));
        let local = effects::root_local(&args[0]);
        let pins = self.pins.len();
        self.pins.extend(local);
        let mut vals = self.seq(&items, After { sum: Some(sum), flags: 0, local });
        self.pins.truncate(pins);
        let shape = self.settle(shape, &mut vals);
        let moving = self.moving_container(&args[0], sum);
        let Place::Mem(place, mem) = self.lvalue(&shape, &vals, true) else {
            unreachable!("variables that methods change are in memory")
        };
        if !moving {
            let mut list = vec![Arg::Lea(place)];
            list.extend(self.pass(&vals[subs..]));
            let got = self.emit(to, list, e.ty);
            return self.got(got, e.ty, callee.raises, &vals);
        }
        // The callee can move or free the element while it holds a pointer to it, so it works on a
        // copy that is stored afterwards, if the element is still there and nobody replaced it.
        let lay = raw(&self.layout(args[0].ty));
        let before = self.o.load(&lay, place, mem);
        self.o.retain(&lay, &before);
        let copy = self.o.b.temp_slot(lay.size);
        self.o.store(&lay, Addr::slot(copy, 0), &before, Mem::Slot);
        if let Shape::Index { list, index, .. } = shape_root(&shape) {
            // `xs[-1]` stays the same element when the list grows.
            let (l, i) = (vals[*list].x[0], vals[*index].x[0]);
            if !matches!(i, X::I(n) if n >= 0) {
                let (l, i) = (self.o.reg(l), self.o.reg(i));
                let len = self.o.b.load(Kind::I64, Addr::v(l, 8), Mem::Head);
                let other = self.o.b.bin(IntOp::Add, W::W64, i, Opnd::V(len));
                let d = self.o.b.int();
                let c = Cmp::Int { cc: Cc::Lt, w: W::W64, a: i, b: Opnd::I(0) };
                self.o.b.inst(Inst::Select { d, c, a: other, b: i });
                vals[*index].x = Xs::one(X::V(d));
                vals[*index].regs = Regs::Fresh;
            }
        }
        let mut list = vec![Arg::Lea(Addr::slot(copy, 0))];
        list.extend(self.pass(&vals[subs..]));
        let got = self.emit(to, list, e.ty);
        self.store_back(&shape, &vals, &lay, copy, &before);
        self.got(got, e.ty, callee.raises, &vals)
    }

    /// The place is inside a list or dict whose storage `sum` can move.
    fn moving_container(&self, place: &Expr, sum: &Sum) -> bool {
        match &place.kind {
            ExprKind::Index { list, .. } => sum.moves.contains(list.ty.0 as usize),
            ExprKind::DictIndex(d, _) => sum.moves.contains(d.ty.0 as usize),
            ExprKind::Field(b, _) if matches!(self.ty(b.ty), Type::Struct(_)) => self.moving_container(b, sum),
            ExprKind::TupleField(b, _) => self.moving_container(b, sum),
            _ => false,
        }
    }

    fn store_back(&mut self, shape: &Shape, vals: &[Val], lay: &Layout, copy: Slot, before: &[X]) {
        fn offset(s: &Shape) -> u32 {
            if let Shape::Member(b, _, off) = s { offset(b) + off } else { 0 }
        }
        let (mut found, gone, end) = (self.o.b.block(), self.o.b.block(), self.o.b.block());
        let at = match shape_root(shape) {
            Shape::Index { list, index, size, .. } => {
                let (l, i) = (self.o.reg(vals[*list].x[0]), vals[*index].x[0]);
                let b = self.o.opnd(i);
                let len = Addr::v(l, 8);
                self.o.b.branch(Cmp::Mem { cc: Cc::Gt, k: Kind::I64, a: len, b, mem: Mem::Head }, found, gone);
                self.o.b.begin(found);
                let data = self.o.b.load(Kind::I64, Addr::v(l, 24), Mem::Head);
                self.scaled(data, i, *size)
            }
            Shape::Dict { dict, key, ty, .. } => {
                let p = self.table_get(*ty, vals[*dict].x[0], &vals[*key]);
                self.o.b.branch(Cmp::Int { cc: Cc::Ne, w: W::W64, a: p, b: Opnd::I(0) }, found, gone);
                self.o.b.begin(found);
                Addr::v(p, 0)
            }
            _ => unreachable!("only elements of containers are copied"),
        };
        let at = at.plus(offset(shape) as i32);
        for (leaf, old) in lay.leaves.iter().zip(before) {
            let X::V(now) = self.o.load_leaf(leaf, at, Mem::Elem) else { unreachable!() };
            let b = self.o.opnd(*old);
            found = self.o.b.block();
            self.o.b.branch(Cmp::Int { cc: Cc::Eq, w: W::W64, a: now, b }, found, gone);
            self.o.b.begin(found);
        }
        let new = self.o.load(lay, Addr::slot(copy, 0), Mem::Slot);
        self.o.store(lay, at, &new, Mem::Elem);
        self.o.release(lay, before, true);
        self.o.b.jump(end);
        self.o.b.begin(gone);
        self.o.release_at(lay, Addr::slot(copy, 0), Mem::Slot, true);
        self.o.b.jump(end);
        self.o.b.begin(end);
    }

    pub fn call_virtual(&mut self, e: &'a Expr, slot: SlotId, args: &'a [Expr]) -> Val {
        let tail = std::mem::take(&mut self.tail);
        let s = &self.u.p.slots[slot.0 as usize];
        // The static type can be more precise than the class that introduced the method.
        let class = match self.ty(args[0].ty) {
            Type::Class(c) => *c,
            _ => s.class,
        };
        let mut targets: Vec<FuncId> = self.u.implementations(slot, class).into_iter().flatten().collect();
        targets.sort();
        targets.dedup();
        let sum = if !targets.is_empty() && targets.len() <= 8 {
            let mut sum = Sum::default();
            for f in &targets {
                sum.union(&self.u.fx.sums[f.0 as usize]);
            }
            sum
        } else {
            self.u.fx.slot_sum(slot)
        };
        let items: Vec<_> = args.iter().map(|a| (a, Mode::Read)).collect();
        let vals = self.seq(&items, After { sum: Some(&sum), ..After::default() });
        let to = if let [only] = targets[..] {
            Callee::Sym(Sym::Fun(only.0))
        } else {
            let first = self.u.t.cid[s.class.0 as usize] as i32;
            let at = self.o.at(vals[0].x[0], 4);
            let cid = self.o.b.load(Kind::U32, at, Mem::Const);
            let table = Base::Sym(Sym::Data(self.u.vtable(slot)));
            Callee::Mem(Addr { base: table, index: Some((cid, 8)), disp: -8 * first })
        };
        self.finish_call(tail, to, &vals, e.ty, s.raises)
    }

    pub fn call_closure(&mut self, e: &'a Expr, callee: &'a Expr, args: &'a [Expr]) -> Val {
        let tail = std::mem::take(&mut self.tail);
        let sum = self.u.fx.closure_sum(args.len());
        let mut items = vec![(callee, Mode::Read)];
        items.extend(args.iter().map(|a| (a, Mode::Read)));
        let mut vals = self.seq(&items, After { sum: Some(&sum), ..After::default() });
        // The function value is the first argument of its code.
        let c = self.o.reg(vals[0].x[0]);
        vals[0].x = Xs::one(X::V(c));
        self.finish_call(tail, Callee::Mem(Addr::v(c, 8)), &vals, e.ty, self.u.p.any_closure_raises)
    }

    pub fn call_extern(&mut self, e: &'a Expr, id: ExternId, args: &'a [Expr]) -> Val {
        let sum = self.u.fx.extern_sum();
        let items: Vec<_> = args.iter().map(|a| (a, Mode::Read)).collect();
        let vals = self.seq(&items, After { sum: Some(&sum), ..After::default() });
        let to = self.u.externs[id.0 as usize];
        self.runtime(to, e.ty, &vals, &[])
    }

    /// A function written in C: the leaves of the values and some constants go in, and its result is extended.
    pub fn runtime(&mut self, to: Sym, ty: TypeId, vals: &[Val], extra: &[Arg]) -> Val {
        let mut args = vec![];
        for v in vals {
            for x in v.x.iter() {
                args.push(self.o.arg(*x));
            }
        }
        args.extend(extra);
        let r = self.c_call(to, args, ty);
        self.release_all_holds(vals);
        r
    }

    /// Calls a C function that returns a value of this type.
    pub fn c_call(&mut self, to: Sym, args: Vec<Arg>, ty: TypeId) -> Val {
        let l = self.layout(ty);
        debug_assert!(l.leaves.len() <= 1, "C functions return simple values");
        let Some(leaf) = l.leaves.first() else {
            self.o.b.call_unit(to, args);
            return Val::new(ty, Xs::new(), Own::None);
        };
        let d = self.o.b.v(leaf.kind.class());
        self.o.b.call(Callee::Sym(to), args, vec![d], false);
        let x = if leaf.kind.class() == Class::Int { self.o.extend(leaf.kind, d) } else { d };
        Val::new(ty, Xs::one(X::V(x)), if self.is_rc(ty) { Own::Owned } else { Own::None })
    }

    /// A method can change a struct that is no variable, in memory that nobody else sees.
    fn settle(&mut self, s: Shape, vals: &mut [Val]) -> Shape {
        match s {
            Shape::Member(b, first, off) => Shape::Member(Box::new(self.settle(*b, vals)), first, off),
            Shape::Value(i) => {
                let v = self.own(Val { movable: None, ..vals[i].clone() });
                let x = self.take(&v);
                let l = self.layout(v.ty);
                let slot = self.o.b.temp_slot(l.size);
                self.o.store(&l, Addr::slot(slot, 0), &x, Mem::Slot);
                vals[i].holds.clear();
                if self.is_rc(v.ty) {
                    let uid = self.push(Held::Slot(v.ty, slot));
                    vals[i].holds.push(uid);
                }
                Shape::Temp(slot)
            }
            s => s,
        }
    }

    // ------------------------------------------------------------- literals

    pub fn enum_literal(&mut self, ty: TypeId, id: EnumId, variant: u32, args: &'a [Expr]) -> Val {
        if self.u.p.enums[id.0 as usize].is_plain() {
            return Val::plain(ty, X::I(variant as i64));
        }
        if args.is_empty() {
            return Val::fixed(ty, X::I(super::data::address(self.u.variant(id, variant))));
        }
        let items: Vec<_> = args.iter().map(|a| (a, Mode::Own)).collect();
        let vals = self.seq(&items, After::default());
        let object = self.u.lay.variant(id, variant);
        let p = self.o.alloc(object.size);
        self.o.b.store(Kind::U32, Addr::v(p, 0), Opnd::I(1), Mem::Const);
        self.o.b.store(Kind::U32, Addr::v(p, 4), Opnd::I(variant as i32), Mem::Const);
        for (v, off) in vals.iter().zip(&object.fields) {
            let l = self.layout(v.ty);
            let x = self.take(v);
            self.o.store(&l, Addr::v(p, *off as i32), &x, Mem::Const);
        }
        Val::new(ty, Xs::one(X::V(p)), Own::Owned)
    }

    pub fn list_literal(&mut self, e: &'a Expr, items: &'a [Expr]) -> Val {
        let Type::List(elem) = *self.ty(e.ty) else { unreachable!() };
        let l = self.layout(elem);
        let n = items.len() as i64;
        let owned = |p: V| Val::new(e.ty, Xs::one(X::V(p)), Own::Owned);
        if items.len() >= 4 && items.iter().all(is_constant) {
            let at = self.u.data.borrow_mut().space(l.size * n as u32, 8);
            for (i, x) in items.iter().enumerate() {
                self.constant(x, at + i as u32 * l.size);
            }
            let args = vec![Arg::Int(super::data::address(at)), Arg::Int(n), self.elem_arg(e.ty)];
            return owned(self.o.b.call_int(Rt::wrk_list_of.sym(), args));
        }
        let list = self.o.b.call_int(Rt::wrk_list_new.sym(), vec![Arg::Int(n), Arg::Int(l.size as i64)]);
        if items.is_empty() {
            return owned(list);
        }
        let v = self.spill(owned(list));
        let data = self.o.b.load(Kind::I64, Addr::v(list, 24), Mem::Head);
        let rc = self.is_rc(elem);
        for (i, x) in items.iter().enumerate() {
            let v = self.expr(x);
            let v = self.own(v);
            let x = self.take(&v);
            let a = self.scaled(data, X::I(i as i64), l.size);
            self.o.store(&l, a, &x, Mem::Elem);
            self.release_holds(&v.holds);
            // The length matters if a later element raises and the list is released half full.
            let raise_later =
                rc && items[i + 1..].iter().any(|x| self.flags(x) & wear_backend_c::effects::W != 0);
            if i + 1 == items.len() || raise_later {
                let len = self.o.opnd(X::I(i as i64 + 1));
                self.o.b.store(Kind::I64, Addr::v(list, 8), len, Mem::Head);
            }
        }
        v
    }

    pub fn elem_arg(&self, list: TypeId) -> Arg {
        Arg::Int(super::data::address(self.u.elem(list)))
    }

    /// Writes a constant to the data.
    fn constant(&self, e: &Expr, at: u32) {
        let number = |n: i128| {
            let size = self.u.lay.of(e.ty).size as usize;
            self.u.data.borrow_mut().set(at, &(n as i64).to_le_bytes()[..size]);
        };
        match &e.kind {
            ExprKind::Int(n) => number(*n),
            ExprKind::Bool(b) => number(*b as i128),
            ExprKind::EnumLit(id, v, _) if self.u.p.enums[id.0 as usize].is_plain() => number(*v as i128),
            ExprKind::EnumLit(id, v, _) => {
                let value = self.u.variant(*id, *v);
                self.u.data.borrow_mut().set_pointer(at, Sym::Data(value));
            }
            ExprKind::Float(x) => self.float(e.ty, *x, at),
            ExprKind::Unary(_, a) => match a.kind {
                ExprKind::Int(n) => number(-n),
                ExprKind::Float(x) => self.float(e.ty, -x, at),
                _ => unreachable!("negative constant"),
            },
            ExprKind::Str(s) => {
                let d = &mut *self.u.data.borrow_mut();
                let text = d.text(s);
                d.set_pointer(at, Sym::Data(text));
            }
            ExprKind::TupleLit(args) | ExprKind::StructLit(_, args) => {
                for (i, a) in args.iter().enumerate() {
                    self.constant(a, at + self.u.lay.member(e.ty, i).2);
                }
            }
            other => unreachable!("constant {other:?}"),
        }
    }

    fn float(&self, ty: TypeId, x: f64, at: u32) {
        let d = &mut *self.u.data.borrow_mut();
        match self.ty(ty) {
            Type::Float(FloatKind::F32) => d.set(at, &(x as f32).to_le_bytes()),
            _ => d.set(at, &x.to_le_bytes()),
        }
    }

    pub fn table_literal(&mut self, e: &'a Expr, items: Vec<(&'a Expr, Option<&'a Expr>)>) -> Val {
        let key = match self.ty(e.ty) {
            Type::Dict(k, _) | Type::Set(k) => *k,
            other => unreachable!("literal of {other:?}"),
        };
        let table = self.o.b.call_int(Rt::wrk_table_new.sym(), vec![]);
        let new = Val::new(e.ty, Xs::one(X::V(table)), Own::Owned);
        if items.is_empty() {
            return new;
        }
        let new = self.spill(new);
        if items.len() > 8 {
            let args = vec![Arg::V(table), Arg::Int(items.len() as i64), self.entry_arg(e.ty)];
            self.o.b.call_unit(Rt::wrk_table_resize.sym(), args);
        }
        let sum = self.u.fx.key_effects(key);
        let raises = self.u.fx.key_raises(key);
        for (k, v) in items {
            let mark = self.o.b.temp_mark();
            let mut ops = vec![(k, Mode::Read)];
            ops.extend(v.map(|v| (v, Mode::Own)));
            let mut vals = self.seq(&ops, After { sum: Some(&sum), ..After::default() });
            match vals.len() {
                1 => {
                    let add = [Rt::wrk_add_i, Rt::wrk_add_f, Rt::wrk_add_s, Rt::wrk_add_u];
                    self.table_call(add, e.ty, X::V(table), &vals[0], vec![], None);
                    if raises {
                        self.check_raise();
                    }
                }
                _ => {
                    let value = vals.pop().unwrap();
                    self.put(e.ty, X::V(table), &vals[0], value, raises);
                }
            }
            self.release_all_holds(&vals);
            self.o.b.free_temps(mark);
        }
        new
    }

    /// `dict[key] = value` with an owned value.
    pub fn put(&mut self, table: TypeId, dict: X, key: &Val, value: Val, raises: bool) {
        // Without an entry for the key, the value must go away like everything else.
        let value = if raises { self.spill(value) } else { value };
        let p = self.o.b.int();
        let put = [Rt::wrk_put_i, Rt::wrk_put_f, Rt::wrk_put_s, Rt::wrk_put_u];
        self.table_call(put, table, dict, key, vec![p], None);
        if raises {
            self.check_raise();
        }
        let x = self.take(&value);
        let l = self.layout(value.ty);
        let target = Addr::v(p, 0);
        if self.is_rc(value.ty) {
            // A new entry has a value of zero bytes.
            let old = self.o.load(&l, target, Mem::Elem);
            self.o.store(&l, target, &x, Mem::Elem);
            self.o.release(&l, &old, true);
        } else {
            self.o.store(&l, target, &x, Mem::Elem);
        }
        self.release_holds(&value.holds);
    }
}

/// The value is known and can lie in the data of the program.
fn is_constant(e: &Expr) -> bool {
    match &e.kind {
        ExprKind::Int(_) | ExprKind::Float(_) | ExprKind::Bool(_) | ExprKind::Str(_) => true,
        ExprKind::Unary(UnOp::Neg, a) => matches!(a.kind, ExprKind::Int(_) | ExprKind::Float(_)),
        // Variants of enums that are more than a number are objects.
        ExprKind::EnumLit(_, _, args) => args.is_empty(),
        ExprKind::TupleLit(args) | ExprKind::StructLit(_, args) => !args.is_empty() && args.iter().all(is_constant),
        _ => false,
    }
}
