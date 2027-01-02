//! Values that lie in memory, and places that are assigned.

use super::emit::fits;
use super::func::{After, Home, Kind as Keeps, Lower, Mode};
use super::val::{Own, Regs, Val, Xs, X};
use super::KeyWay;
use crate::layout::Layout;
use crate::mir::Slot;
use crate::mir::*;
use crate::rt::Rt;
use wear_ir::*;
use wear_syntax::source::Span;

/// A value, or where it can be read from.
pub enum Src {
    Val(Val),
    /// The `Val` has no leaves yet, but everything that is known about the reference.
    Mem(Addr, Mem, Val),
}

/// A place whose sub-expressions were evaluated; indices refer to their values.
pub enum Shape {
    Local(LocalId),
    Global(GlobalId, Span),
    ClassField { obj: usize, off: u32 },
    /// Part of a struct or tuple: number of its first leaf, and its offset.
    Member(Box<Shape>, usize, u32),
    Index { list: usize, index: usize, unchecked: bool, loc: u32, size: u32 },
    Dict { dict: usize, key: usize, ty: TypeId, loc: u32 },
    /// Not a place: the value itself.
    Value(usize),
    /// Memory that holds such a value.
    Temp(Slot),
}

/// Where something can be stored.
#[derive(Clone, Copy)]
pub enum Place {
    /// Registers of a local, from this leaf on.
    Regs(LocalId, usize),
    Mem(Addr, Mem),
}

/// The container, variable or value that the place is in.
pub fn shape_root(s: &Shape) -> &Shape {
    match s {
        Shape::Member(b, ..) => shape_root(b),
        s => s,
    }
}

impl<'a> Lower<'a> {
    /// A reference that is read from a slot of type `ty`.
    fn slot_info(&self, ty: TypeId) -> Val {
        if self.is_rc(ty) {
            Val { slots: vec![ty], ..Val::new(ty, Xs::new(), Own::Borrowed) }
        } else {
            Val::new(ty, Xs::new(), Own::None)
        }
    }

    /// What is known about a part of a value: it is as stable as the whole.
    fn part_info(&self, ty: TypeId, whole: Val) -> Val {
        let rc = self.is_rc(ty);
        let slots = if rc && !whole.slots.is_empty() { vec![ty] } else { vec![] };
        Val { ty, own: if rc { Own::Borrowed } else { Own::None }, slots, fixed: false, movable: None, ..whole }
    }

    /// The holds of an address are needed until the value was read.
    fn keep(info: Val, of: &[Val]) -> Val {
        let mut info = info;
        for v in of {
            info.holds.extend(&v.holds);
            info.uses.extend(&v.uses);
        }
        info
    }

    pub fn source(&mut self, e: &'a Expr) -> Src {
        let ty = e.ty;
        match &e.kind {
            ExprKind::Local(l) => self.local(e, *l),
            ExprKind::Global(g) => {
                let a = self.global(*g, e.span);
                Src::Mem(a, Mem::Global, self.slot_info(ty))
            }
            ExprKind::Field(base, i) => match self.ty(base.ty) {
                Type::Class(c) => {
                    let v = self.expr(base);
                    let v = self.read(v);
                    let off = self.u.lay.class(*c).fields[*i as usize];
                    let a = self.o.at(v.x[0], off as i32);
                    Src::Mem(a, Mem::Field, Self::keep(self.slot_info(ty), &[v]))
                }
                _ => self.member(e, base, *i as usize),
            },
            ExprKind::TupleField(base, i) => self.member(e, base, *i as usize),
            ExprKind::EnumField(a, variant, i) => {
                let v = self.expr(a);
                let v = self.read(v);
                let Type::Enum(id) = self.ty(a.ty) else { unreachable!() };
                let off = self.u.lay.variant(*id, *variant).fields[*i as usize];
                let at = self.o.at(v.x[0], off as i32);
                // The payload never changes, so it lives as long as the whole.
                let mut info = self.slot_info(ty);
                info.slots.clone_from(&v.slots);
                Src::Mem(at, Mem::Const, Self::keep(info, &[v]))
            }
            ExprKind::Index { list, index, unchecked } => {
                let vals = self.seq(&[(list, Mode::Read), (index, Mode::Read)], After::default());
                let size = self.layout(ty).size;
                let a = self.element(vals[0].x[0], vals[1].x[0], *unchecked, self.loc(e.span), size);
                Src::Mem(a, Mem::Elem, Self::keep(self.slot_info(ty), &vals))
            }
            ExprKind::DictIndex(d, k) => {
                let vals = self.seq(&[(d, Mode::Read), (k, Mode::Read)], After::default());
                let p = self.dict_at(d.ty, &vals[0], &vals[1], self.loc(e.span));
                Src::Mem(Addr::v(p, 0), Mem::Elem, Self::keep(self.slot_info(ty), &vals))
            }
            ExprKind::Builtin(b @ (Builtin::DictKeyAt | Builtin::DictValueAt | Builtin::SetAt), args) => {
                let vals = self.reads(args);
                let table = args[0].ty;
                let mut list = self.o.args(&[vals[0].x[0], vals[1].x[0]]);
                list.push(self.entry_arg(table));
                list.push(Arg::Int(self.loc(e.span) as i64));
                let p = self.o.b.call_int(Rt::wrk_table_at.sym(), list);
                let info = Self::keep(self.slot_info(ty), &vals);
                if *b == Builtin::DictValueAt {
                    let (val, _) = self.u.entry_layout(table);
                    return Src::Mem(Addr::v(p, val as i32), Mem::Elem, info);
                }
                self.key_in(p, ty, info)
            }
            ExprKind::Unwrap { expr, checked } => self.unwrap(e, expr, *checked),
            // All classes share one pointer type.
            ExprKind::Upcast(a) | ExprKind::Downcast(a) => match self.source(a) {
                Src::Val(v) => Src::Val(Val { ty, ..v }),
                Src::Mem(a, m, v) => Src::Mem(a, m, Val { ty, ..v }),
            },
            _ => Src::Val(self.compute(e)),
        }
    }

    /// The key of the entry at `p`. Numbers are stored with 64 bits.
    fn key_in(&mut self, p: V, ty: TypeId, info: Val) -> Src {
        let a = Addr::v(p, 8);
        match self.ty(ty) {
            Type::Float(FloatKind::F32) => {
                let wide = self.o.b.load(Kind::F64, a, Mem::Elem);
                let d = self.o.b.float();
                self.o.b.inst(Inst::FloatToFloat { to: F::F32, d, a: wide });
                self.release_holds(&info.holds);
                Src::Val(Val::plain(ty, X::V(d)))
            }
            Type::Int(_) | Type::Bool => {
                let v = self.o.b.load(Kind::I64, a, Mem::Elem);
                self.release_holds(&info.holds);
                Src::Val(Val::plain(ty, X::V(v)))
            }
            _ => Src::Mem(a, Mem::Elem, info),
        }
    }

    pub fn fetch(&mut self, s: Src) -> Val {
        match s {
            Src::Val(v) => v,
            Src::Mem(a, mem, info) => {
                let l = self.layout(info.ty);
                let x = self.o.load(&l, a, mem);
                if info.own == Own::None {
                    self.release_holds(&info.holds);
                    return Val::new(info.ty, x, Own::None);
                }
                Val { x, ..info }
            }
        }
    }

    fn local(&mut self, e: &Expr, l: LocalId) -> Src {
        let Some(info) = &self.locals[l.0 as usize] else { return Src::Val(self.nothing(e.ty)) };
        let (home, kind) = (info.home.clone(), info.kind);
        match home {
            Home::Cell(p) => {
                let (_, at) = self.u.lay.cell(self.local_type(l));
                Src::Mem(Addr::v(p, at as i32), Mem::Boxed, self.slot_info(e.ty))
            }
            Home::Place(p) => Src::Mem(Addr::v(p, 0), Mem::Any, self.slot_info(e.ty)),
            Home::Regs(_) | Home::Slot(_) => {
                let mut v = Val::new(e.ty, Xs::new(), if self.is_rc(e.ty) { Own::Borrowed } else { Own::None });
                if let Keeps::Owned(_) = kind {
                    v.uses = vec![l];
                    if self.last.is_last(e) {
                        v.movable = Some(l);
                    }
                }
                match home {
                    Home::Regs(x) => {
                        v.x = x;
                        v.regs = if self.f.locals[l.0 as usize].mutated { Regs::Mutable } else { Regs::Local };
                        Src::Val(v)
                    }
                    Home::Slot(s) => Src::Mem(Addr::slot(s, 0), Mem::Slot, v),
                    _ => unreachable!(),
                }
            }
        }
    }

    /// Address of a global variable. One without a natural zero value is checked.
    fn global(&mut self, g: GlobalId, span: Span) -> Addr {
        let global = &self.u.p.globals[g.0 as usize];
        let place = self.u.globals[g.0 as usize];
        let a = Addr::sym(Sym::Data(place.at), 0);
        if global.needs_check {
            let (k, mark) = match place.set {
                Some(at) => (Kind::U8, Addr::sym(Sym::Data(at), 0)),
                None => (Kind::I64, a),
            };
            let bad = self.o.b.cold_block();
            let c = Cmp::Mem { cc: Cc::Eq, k, a: mark, b: Opnd::I(0), mem: Mem::Global };
            self.o.b.inst(Inst::Exit { c, to: bad });
            let here = self.o.b.current();
            self.o.b.begin(bad);
            let late = "__del__ uses a global that was released at the end of the program";
            let (msg, late) = {
                let d = &mut *self.u.data.borrow_mut();
                let msg = d.c_text(&format!("global '{}' used before it was initialised", global.name));
                (super::data::address(msg), super::data::address(d.c_text(late)))
            };
            let (msg, late, d) = (self.o.reg(X::I(msg)), self.o.reg(X::I(late)), self.o.b.int());
            let ending = Addr::sym(Rt::wr_ending.sym(), 0);
            let c = Cmp::Mem { cc: Cc::Ne, k: Kind::U8, a: ending, b: Opnd::I(0), mem: Mem::Global };
            self.o.b.inst(Inst::Select { d, c, a: late, b: msg });
            let dead = self.dead;
            self.panic_at(X::V(d), self.loc(span));
            self.dead = dead;
            self.o.b.resume(here);
        }
        a
    }

    /// Part of a struct or tuple.
    fn member(&mut self, e: &'a Expr, base: &'a Expr, i: usize) -> Src {
        let (ty, first, off) = self.u.lay.member(base.ty, i);
        debug_assert!(self.layout(ty).leaves.len() == self.layout(e.ty).leaves.len());
        match self.source(base) {
            Src::Mem(a, mem, whole) => Src::Mem(a.plus(off as i32), mem, self.part_info(e.ty, whole)),
            Src::Val(v) => {
                let v = self.read(v);
                let n = self.layout(ty).leaves.len();
                let x: Xs = v.x[first..first + n].iter().copied().collect();
                if !self.is_rc(e.ty) {
                    self.release_holds(&v.holds);
                    return Src::Val(Val { regs: v.regs, ..Val::new(e.ty, x, Own::None) });
                }
                Src::Val(Val { x, ..self.part_info(e.ty, v) })
            }
        }
    }

    fn unwrap(&mut self, e: &'a Expr, inner: &'a Expr, checked: bool) -> Src {
        let loc = self.loc(e.span);
        let s = self.source(inner);
        if self.u.t.is_ptr(e.ty) {
            let v = self.fetch(s);
            if checked {
                let p = self.o.reg(v.x[0]);
                self.check(Cmp::Int { cc: Cc::Eq, w: W::W64, a: p, b: Opnd::I(0) }, "value is none", loc);
            }
            return Src::Val(Val { ty: e.ty, ..v });
        }
        // The mark is the first leaf, the value follows.
        match s {
            Src::Mem(a, mem, whole) => {
                if checked {
                    self.check(Cmp::Mem { cc: Cc::Eq, k: Kind::U8, a, b: Opnd::I(0), mem }, "value is none", loc);
                }
                let off = crate::layout::align_up(1, self.layout(e.ty).align);
                // The value has the slots of the whole.
                Src::Mem(a.plus(off as i32), mem, Val { ty: e.ty, ..whole })
            }
            Src::Val(v) => {
                if checked {
                    let has = self.o.reg(v.x[0]);
                    self.check(Cmp::Int { cc: Cc::Eq, w: W::W32, a: has, b: Opnd::I(0) }, "value is none", loc);
                }
                let v = self.unregister(v);
                let x = v.x[1..].iter().copied().collect();
                Src::Val(Val { ty: e.ty, x, ..v })
            }
        }
    }

    // ------------------------------------------------------------ elements

    /// Position of an element, which is in the list.
    pub fn check_index(&mut self, list: V, i: X, loc: u32) -> X {
        let len = Addr::v(list, 8);
        if let X::I(n) = i {
            if let (true, Some(small)) = (n >= 0, fits(n)) {
                let bad = self.o.b.cold_block();
                let c = Cmp::Mem { cc: Cc::Le, k: Kind::I64, a: len, b: Opnd::I(small), mem: Mem::Head };
                self.o.b.inst(Inst::Exit { c, to: bad });
                let here = self.o.b.current();
                self.o.b.begin(bad);
                let len = self.o.b.load(Kind::I64, len, Mem::Head);
                let args = vec![Arg::Int(n), Arg::V(len), Arg::Int(loc as i64)];
                self.o.b.call_unit(Rt::wr_panic_index.sym(), args);
                self.o.b.term(Term::Never);
                self.o.b.resume(here);
                return i;
            }
        }
        let i = self.o.reg(i);
        let d = self.o.b.int();
        self.o.b.inst(Inst::Index { d, i, len, loc });
        X::V(d)
    }

    /// Address of an element of a list.
    pub fn element(&mut self, list: X, index: X, unchecked: bool, loc: u32, size: u32) -> Addr {
        let list = self.o.reg(list);
        let i = if unchecked { index } else { self.check_index(list, index, loc) };
        let data = self.o.b.load(Kind::I64, Addr::v(list, 24), Mem::Head);
        self.scaled(data, i, size)
    }

    /// `base + i * size`
    pub fn scaled(&mut self, base: V, i: X, size: u32) -> Addr {
        if let X::I(n) = i {
            if let Some(disp) = n.checked_mul(size as i64).and_then(fits) {
                return Addr::v(base, disp);
            }
        }
        let i = self.o.reg(i);
        let index = match size {
            1 | 2 | 4 | 8 => (i, size as u8),
            _ if size % 8 == 0 => (self.o.b.bin(IntOp::Mul, W::W64, i, Opnd::I(size as i32 / 8)), 8),
            _ => (self.o.b.bin(IntOp::Mul, W::W64, i, Opnd::I(size as i32)), 1),
        };
        Addr { base: Base::V(base), index: Some(index), disp: 0 }
    }

    // --------------------------------------------------------------- tables

    pub fn entry_arg(&self, table: TypeId) -> Arg {
        Arg::Int(super::data::address(self.u.entry(table)))
    }

    /// A key as the runtime wants it.
    pub fn key_arg(&mut self, key: &Val) -> (KeyWay, Arg) {
        let way = self.u.key_way(key.ty);
        let arg = match way {
            KeyWay::Int | KeyWay::Str => self.o.arg(key.x[0]),
            KeyWay::Float => {
                let x = self.to_f64(key.x[0], key.ty);
                self.o.arg(x)
            }
            KeyWay::User => {
                let l = self.layout(key.ty);
                let s = self.o.b.temp_slot(l.size);
                self.o.store(&l, Addr::slot(s, 0), &key.x, Mem::Slot);
                Arg::Lea(Addr::slot(s, 0))
            }
        };
        (way, arg)
    }

    /// Calls one of the functions that exist once per way to pass a key. The entry description is added.
    pub fn table_call(&mut self, op: [Rt; 4], table: TypeId, d: X, key: &Val, rets: Vec<V>, loc: Option<u32>) {
        let d = self.o.arg(d);
        let (way, key) = self.key_arg(key);
        let mut args = vec![d, key, self.entry_arg(table)];
        args.extend(loc.map(|l| Arg::Int(l as i64)));
        let f = op[way as usize];
        self.o.b.call(Callee::Sym(f.sym()), args, rets, false);
    }

    /// Address of the value of a key, null when it is missing or after an error.
    pub fn table_get(&mut self, table: TypeId, d: X, key: &Val) -> V {
        let p = self.o.b.int();
        self.table_call([Rt::wrk_get_i, Rt::wrk_get_f, Rt::wrk_get_s, Rt::wrk_get_u], table, d, key, vec![p], None);
        p
    }

    /// Address of the value of an existing entry; panics when the key is missing.
    fn dict_at(&mut self, ty: TypeId, dict: &Val, key: &Val, loc: u32) -> V {
        if !self.u.fx.key_raises(key.ty) {
            let p = self.o.b.int();
            let op = [Rt::wrk_at_i, Rt::wrk_at_f, Rt::wrk_at_s, Rt::wrk_at_u];
            self.table_call(op, ty, dict.x[0], key, vec![p], Some(loc));
            return p;
        }
        let p = self.table_get(ty, dict.x[0], key);
        self.check_raise();
        self.check(Cmp::Int { cc: Cc::Eq, w: W::W64, a: p, b: Opnd::I(0) }, "key not found", loc);
        p
    }

    // --------------------------------------------------------------- places

    /// Splits a place into the expressions to evaluate first and the path from there.
    pub fn shape(&mut self, e: &'a Expr, subs: &mut Vec<(&'a Expr, Mode)>) -> Shape {
        let loc = self.loc(e.span);
        match &e.kind {
            ExprKind::Local(l) => Shape::Local(*l),
            ExprKind::Global(g) => Shape::Global(*g, e.span),
            ExprKind::Field(base, i) => match self.ty(base.ty) {
                Type::Class(c) => {
                    subs.push((base, Mode::Read));
                    Shape::ClassField { obj: subs.len() - 1, off: self.u.lay.class(*c).fields[*i as usize] }
                }
                _ => {
                    let (_, first, off) = self.u.lay.member(base.ty, *i as usize);
                    Shape::Member(Box::new(self.shape(base, subs)), first, off)
                }
            },
            ExprKind::TupleField(base, i) => {
                let (_, first, off) = self.u.lay.member(base.ty, *i as usize);
                Shape::Member(Box::new(self.shape(base, subs)), first, off)
            }
            ExprKind::Index { list, index, unchecked } => {
                subs.push((list, Mode::Read));
                subs.push((index, Mode::Read));
                let size = self.layout(e.ty).size;
                Shape::Index { list: subs.len() - 2, index: subs.len() - 1, unchecked: *unchecked, loc, size }
            }
            ExprKind::DictIndex(d, k) => {
                subs.push((d, Mode::Read));
                subs.push((k, Mode::Read));
                Shape::Dict { dict: subs.len() - 2, key: subs.len() - 1, ty: d.ty, loc }
            }
            _ => {
                subs.push((e, Mode::Read));
                Shape::Value(subs.len() - 1)
            }
        }
    }

    /// Where the place is. Contains the bounds check, and with `read` the check of a global.
    pub fn lvalue(&mut self, s: &Shape, vals: &[Val], read: bool) -> Place {
        match s {
            Shape::Local(l) => match self.info(*l).home {
                Home::Regs(_) => Place::Regs(*l, 0),
                Home::Slot(s) => Place::Mem(Addr::slot(s, 0), Mem::Slot),
                Home::Cell(p) => {
                    let (_, at) = self.u.lay.cell(self.local_type(*l));
                    Place::Mem(Addr::v(p, at as i32), Mem::Boxed)
                }
                Home::Place(p) => Place::Mem(Addr::v(p, 0), Mem::Any),
            },
            Shape::Global(g, span) if read => Place::Mem(self.global(*g, *span), Mem::Global),
            Shape::Global(g, _) => {
                Place::Mem(Addr::sym(Sym::Data(self.u.globals[g.0 as usize].at), 0), Mem::Global)
            }
            Shape::ClassField { obj, off } => Place::Mem(self.o.at(vals[*obj].x[0], *off as i32), Mem::Field),
            Shape::Member(base, first, off) => match self.lvalue(base, vals, read) {
                Place::Regs(l, n) => Place::Regs(l, n + first),
                Place::Mem(a, mem) => Place::Mem(a.plus(*off as i32), mem),
            },
            Shape::Index { list, index, unchecked, loc, size } => {
                Place::Mem(self.element(vals[*list].x[0], vals[*index].x[0], *unchecked, *loc, *size), Mem::Elem)
            }
            Shape::Dict { dict, key, ty, loc } => {
                let p = self.dict_at(*ty, &vals[*dict], &vals[*key], *loc);
                Place::Mem(Addr::v(p, 0), Mem::Elem)
            }
            Shape::Temp(slot) => Place::Mem(Addr::slot(*slot, 0), Mem::Slot),
            Shape::Value(_) => unreachable!("settled before"),
        }
    }

    /// Reads a place.
    pub fn load_place(&mut self, p: Place, l: &Layout) -> Xs {
        match p {
            Place::Regs(local, first) => {
                let Home::Regs(x) = self.info(local).home else { unreachable!() };
                x[first..first + l.leaves.len()].iter().copied().collect()
            }
            Place::Mem(a, mem) => self.o.load(l, a, mem),
        }
    }

    pub fn store_place(&mut self, p: Place, l: &Layout, xs: &[X]) {
        match p {
            Place::Regs(local, first) => {
                let Home::Regs(x) = self.info(local).home else { unreachable!() };
                let to = &x[first..first + xs.len()];
                // `a, b = b, a` reads what was already written.
                let clash = (1..xs.len()).any(|i| matches!(xs[i], X::V(_)) && to[..i].contains(&xs[i]));
                let copies;
                let xs = if clash {
                    copies = self.o.copy(xs, l);
                    &copies[..]
                } else {
                    xs
                };
                for (d, x) in to.iter().zip(xs) {
                    let X::V(d) = *d else { unreachable!("a variable that is assigned has registers") };
                    self.o.set(d, *x);
                }
            }
            Place::Mem(a, mem) => self.o.store(l, a, xs, mem),
        }
    }
}
