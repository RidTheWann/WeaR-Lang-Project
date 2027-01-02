//! Functions and tables that no function of the program stands for: what drops objects, adapters, the start and the
//! end of the program.

use super::data::address;
use super::emit::{zero, Emit};
use super::val::{Xs, X};
use super::{KeyWay, Unit};
use crate::layout::CLOSURE_HEADER;
use crate::mir::Class;
use crate::mir::*;
use crate::rt::Rt;
use std::collections::BTreeMap;
use wear_backend_c::bits::BitSet;
use wear_ir::walk::{self, Node};
use wear_ir::*;

/// `wr_program` in `kilat.h`
pub const HEADER_SIZE: u32 = 48;
/// `wrk_fn` in `kilat.h`
const FN_SIZE: u32 = 48;
/// `WR_DROP_LIMIT`
const DROP_LIMIT: i32 = 256;

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Gen {
    /// Initialises the globals, runs `main`, releases the globals.
    Run,
    /// Reports an error that left the program.
    Uncaught,
    // The object whose last reference went away is the only argument of these.
    DropClass(ClassId),
    /// An object of any class.
    DropAny,
    DropEnum(EnumId),
    /// Lists and tables, with the description in the data.
    DropList(u32),
    DropTable(u32),
    /// An object without references, of this size.
    FreeBlock(u32),
    DropFn,
    DropClosure(FuncId),
    DropCell(TypeId),
    // The argument is the address of a value or an entry.
    RetainParts(TypeId),
    ReleaseParts(TypeId),
    RetainEntry(TypeId),
    ReleaseEntry(TypeId),
    HashKey(TypeId),
    EqKeys(TypeId),
    /// Code of the function value that stands for a function.
    Thunk(FuncId),
    /// Makes the value of a closure without captured variables.
    MakeClosure(FuncId),
}

impl<'a> Unit<'a> {
    pub fn drop_cell(&self, t: TypeId) -> Drop {
        let g = if self.t.is_rc(t) { Gen::DropCell(t) } else { Gen::FreeBlock(self.lay.cell(t).0) };
        Drop::Fun(self.gen(g))
    }

    /// The drop function of a closure also tells which function it is.
    pub fn drop_closure(&self, f: FuncId) -> Sym {
        self.gen(Gen::DropClosure(f))
    }

    fn name_of(&self, g: Gen) -> String {
        let p = self.p;
        match g {
            Gen::Run => "start of the program".into(),
            Gen::Uncaught => "uncaught error".into(),
            Gen::DropClass(c) => format!("drop {}", p.classes[c.0 as usize].name),
            Gen::DropEnum(e) => format!("drop {}", p.enums[e.0 as usize].name),
            Gen::DropClosure(f) => format!("drop function value {}", p.funcs[f.0 as usize].name),
            Gen::Thunk(f) => format!("function value {}", p.funcs[f.0 as usize].name),
            Gen::MakeClosure(f) => format!("new function value {}", p.funcs[f.0 as usize].name),
            Gen::DropCell(t) | Gen::RetainParts(t) | Gen::ReleaseParts(t) | Gen::HashKey(t) | Gen::EqKeys(t) => {
                format!("{g:?} {}", p.type_name(t))
            }
            Gen::RetainEntry(t) | Gen::ReleaseEntry(t) => format!("{g:?} {}", p.type_name(t)),
            g => format!("{g:?}"),
        }
    }

    pub fn generate(&'a self, g: Gen) -> Fun {
        let mut o = Emit::new(self, self.name_of(g));
        match g {
            Gen::Run => o.run(),
            Gen::Uncaught => o.uncaught(),
            Gen::DropClass(c) => o.drop_class(c, self.gen(g)),
            Gen::DropAny => {
                let p = o.b.param(Class::Int);
                let cid = o.b.load(Kind::U32, Addr::v(p, 4), Mem::Const);
                let table = Base::Sym(Sym::Data(self.class_drops()));
                o.tail(Callee::Mem(Addr { base: table, index: Some((cid, 8)), disp: 0 }), vec![Arg::V(p)], vec![]);
            }
            Gen::DropEnum(e) => o.drop_enum(e, self.gen(g)),
            Gen::DropList(at) | Gen::DropTable(at) => {
                let p = o.b.param(Class::Int);
                let f = if matches!(g, Gen::DropList(_)) { Rt::wrk_list_drop } else { Rt::wrk_table_drop };
                o.tail(Callee::Sym(f.sym()), vec![Arg::V(p), Arg::Int(address(at))], vec![]);
            }
            Gen::FreeBlock(size) => {
                let p = o.b.param(Class::Int);
                o.free(p, size);
                o.b.term(Term::Ret(vec![]));
            }
            Gen::DropFn => {
                let p = o.b.param(Class::Int);
                o.tail(Callee::Mem(Addr::v(p, 16)), vec![Arg::V(p)], vec![]);
            }
            Gen::DropClosure(f) => o.drop_closure(f, self.gen(g)),
            Gen::DropCell(t) => {
                let p = o.b.param(Class::Int);
                let (size, at) = self.lay.cell(t);
                o.release_at(&self.lay.of(t), Addr::v(p, at as i32), Mem::Boxed, true);
                o.free(p, size);
                o.b.term(Term::Ret(vec![]));
            }
            Gen::RetainParts(t) | Gen::ReleaseParts(t) => {
                let p = o.b.param(Class::Int);
                o.count_parts(&[(t, 0)], p, matches!(g, Gen::RetainParts(_)));
                o.b.term(Term::Ret(vec![]));
            }
            Gen::RetainEntry(t) | Gen::ReleaseEntry(t) => {
                let p = o.b.param(Class::Int);
                let (val, _) = self.entry_layout(t);
                let parts: Vec<(TypeId, u32)> = match self.t.get(t) {
                    Type::Dict(k, v) => vec![(*k, 8), (*v, val)],
                    Type::Set(k) => vec![(*k, 8)],
                    other => unreachable!("entries of {other:?}"),
                };
                o.count_parts(&parts, p, matches!(g, Gen::RetainEntry(_)));
                o.b.term(Term::Ret(vec![]));
            }
            Gen::HashKey(k) => o.key_op(k, self.p.key_ops[&k].hash, 1),
            Gen::EqKeys(k) => o.key_op(k, self.p.key_ops[&k].eq, 2),
            Gen::Thunk(f) => o.thunk(f),
            Gen::MakeClosure(f) => {
                let p = o.alloc(CLOSURE_HEADER);
                o.b.store(Kind::U32, Addr::v(p, 0), Opnd::I(1), Mem::Const);
                o.store_x(Kind::I64, Addr::v(p, 8), X::S(Sym::Fun(f.0)), Mem::Const);
                o.store_x(Kind::I64, Addr::v(p, 16), X::S(self.drop_closure(f)), Mem::Const);
                o.b.term(Term::Ret(vec![p]));
            }
        }
        o.b.finish()
    }

    // -------------------------------------------------------------- tables

    /// The `wr_program` at the start of the data.
    pub fn header(&self) {
        let (run, uncaught) = (self.gen(Gen::Run), self.gen(Gen::Uncaught));
        let names = self.class_names();
        let d = &mut *self.data.borrow_mut();
        let files: Vec<u32> = if self.map.files.is_empty() {
            vec![d.c_text("?")]
        } else {
            self.map.files.iter().map(|f| d.c_text(&f.path)).collect()
        };
        let table = d.space(files.len() as u32 * 8, 8);
        for (i, f) in files.iter().enumerate() {
            d.set_pointer(table + i as u32 * 8, Sym::Data(*f));
        }
        d.set_pointer(0, run);
        d.set_pointer(8, uncaught);
        d.set_pointer(16, Sym::Data(table));
        d.set_pointer(24, Sym::Data(names));
    }

    /// Names of all classes, by class number.
    pub fn class_names(&self) -> u32 {
        if let Some(at) = self.cache.borrow().class_names {
            return at;
        }
        let d = &mut *self.data.borrow_mut();
        let at = d.space((self.by_cid.len() as u32 * 8).max(8), 8);
        for (i, c) in self.by_cid.iter().enumerate() {
            let name = d.text(&self.p.classes[c.0 as usize].name);
            d.set_pointer(at + i as u32 * 8, Sym::Data(name));
        }
        self.cache.borrow_mut().class_names = Some(at);
        at
    }

    /// Everything about functions that are used as values, for programs that compare them or ask for their names.
    pub fn function_table(&self) {
        // Those that `FuncRef` mentions.
        let mut named = BitSet::default();
        for f in self.cache.borrow().closures.keys() {
            named.insert(f.0 as usize);
        }
        let mut origins: BTreeMap<&Origin, u32> = BTreeMap::new();
        let found: Vec<usize> =
            (0..self.p.funcs.len()).filter(|i| self.p.funcs[*i].is_closure || named.contains(*i)).collect();
        let table = self.data.borrow_mut().space(found.len() as u32 * FN_SIZE, 8);
        for (n, &i) in found.iter().enumerate() {
            let (f, id) = (&self.p.funcs[i], FuncId(i as u32));
            let key = if f.is_closure { self.drop_closure(id) } else { Sym::Data(self.closure_of(id)) };
            let alone = f.is_closure && f.captures.is_empty();
            let make = alone.then(|| self.gen(Gen::MakeClosure(id)));
            let object = self.lay.closure(f);
            let d = &mut *self.data.borrow_mut();
            let at = table + n as u32 * FN_SIZE;
            d.set_pointer(at, key);
            if let Some(called) = &f.called {
                let held = f.called_as.map(|n| (n, &f.locals[f.captures[n as usize].0 as usize]));
                match held.filter(|(_, l)| !l.boxed) {
                    Some((n, l)) => {
                        d.set32(at + 16, object.fields[n as usize]);
                        d.set(at + 20, &[(l.ty != TypeTable::STR) as u8]);
                    }
                    None => {
                        let name = d.text(called);
                        d.set_pointer(at + 8, Sym::Data(name));
                    }
                }
            }
            if let Some(o) = &f.origin {
                let wrapper = o.name == WRAPPER;
                d.set(at + 21, &[wrapper as u8, o.name.starts_with("class ") as u8, (o.bound && !wrapper) as u8]);
                if !wrapper {
                    let next = origins.len() as u32 + 1;
                    d.set32(at + 24, *origins.entry(o).or_insert(next));
                }
            }
            if alone || named.contains(i) {
                let nameless = f.origin.is_none() || is_lambda(f);
                let varies = f.is_closure && nameless && self.reads_variables(f, &mut vec![]);
                d.set64(at + 32, if varies { -(i as i64 + 1) } else { i as i64 + 1 });
            }
            if let (Some(make), false) = (make, named.contains(i)) {
                d.set_pointer(at + 40, make);
            }
        }
        let d = &mut *self.data.borrow_mut();
        d.set_pointer(32, Sym::Data(table));
        d.set64(40, found.len() as i64);
    }

    /// The function or one in it uses a variable of the program.
    fn reads_variables<'b>(&'b self, f: &'b Func, seen: &mut Vec<&'b str>) -> bool {
        seen.push(&f.symbol);
        let mut inner = vec![];
        let mut found = false;
        walk::each_expr(Node::Block(&f.body), &mut |e| match &e.kind {
            ExprKind::Global(g) => found |= self.p.globals[g.0 as usize].varies,
            ExprKind::Closure { func, .. } => inner.push(&self.p.funcs[func.0 as usize]),
            ExprKind::Call(func, _) => inner.extend(Some(&self.p.funcs[func.0 as usize]).filter(|f| is_lambda(f))),
            _ => {}
        });
        found || inner.into_iter().any(|g| !seen.contains(&&*g.symbol) && self.reads_variables(g, seen))
    }

    /// A field of type `Base` can hold an object of class `c`.
    fn reaches_base(&self, reach: &BitSet, c: ClassId) -> bool {
        reach.iter().any(|t| matches!(self.t.get(TypeId(t as u32)), Type::Class(b) if self.t.is_subclass(c, *b)))
    }
}

/// `grow = lambda x: x * scale` is a function with a name too.
fn is_lambda(f: &Func) -> bool {
    f.called.as_deref() == Some("<lambda>")
}

impl Emit<'_> {
    /// Calls a function at the very end. All arguments fit in registers.
    fn tail(&mut self, to: Callee, args: Vec<Arg>, rets: Vec<Class>) {
        let floats =
            args.iter().filter(|a| matches!(a, Arg::V(v) if self.b.f.regs[v.0 as usize] == Class::Float)).count();
        if floats <= 8 && args.len() - floats <= 6 {
            return self.b.term(Term::TailCall(Box::new(Call { to, args, rets: vec![], cold: false })));
        }
        let rets: Vec<V> = rets.into_iter().map(|c| self.b.v(c)).collect();
        self.b.call(to, args, rets.clone(), false);
        self.b.term(Term::Ret(rets));
    }

    // ------------------------------------------------------ end of objects

    /// `WR_DROP_ENTER`: chains of objects that are too long go on a list.
    fn enter(&mut self, p: V, me: Sym) {
        let depth = Addr::sym(Rt::wr_drop_depth.sym(), 0);
        let n = self.b.load(Kind::U32, depth, Mem::Global);
        let far = self.b.cold_block();
        self.b.inst(Inst::Exit { c: Cmp::Int { cc: Cc::Ae, w: W::W32, a: n, b: Opnd::I(DROP_LIMIT) }, to: far });
        let here = self.b.current();
        self.b.begin(far);
        self.b.call_unit(Rt::wr_drop_defer.sym(), vec![Arg::V(p), Arg::Lea(Addr::sym(me, 0))]);
        self.b.term(Term::Ret(vec![]));
        self.b.resume(here);
        let n = self.b.bin(IntOp::Add, W::W32, n, Opnd::I(1));
        self.b.store(Kind::U32, depth, Opnd::V(n), Mem::Global);
    }

    /// `WR_DROP_LEAVE`, and the end of the function.
    fn leave(&mut self, deep: bool) {
        if deep {
            let depth = Addr::sym(Rt::wr_drop_depth.sym(), 0);
            let n = self.b.load(Kind::U32, depth, Mem::Global);
            let n = self.b.bin(IntOp::Sub, W::W32, n, Opnd::I(1));
            self.b.store(Kind::U32, depth, Opnd::V(n), Mem::Global);
            let (last, drain, out) = (self.b.block(), self.b.cold_block(), self.b.block());
            self.b.branch(Cmp::Int { cc: Cc::Eq, w: W::W32, a: n, b: Opnd::I(0) }, last, out);
            self.b.begin(last);
            let waiting = Addr::sym(Rt::wr_drop_len.sym(), 0);
            let c = Cmp::Mem { cc: Cc::Ne, k: Kind::I64, a: waiting, b: Opnd::I(0), mem: Mem::Global };
            self.b.branch(c, drain, out);
            self.b.begin(drain);
            self.b.call_unit(Rt::wr_drop_drain.sym(), vec![]);
            self.b.jump(out);
            self.b.begin(out);
        }
        self.b.term(Term::Ret(vec![]));
    }

    fn clear_weak(&mut self, p: V) {
        let (some, next) = (self.b.cold_block(), self.b.block());
        let c = Cmp::Mem { cc: Cc::Ne, k: Kind::I64, a: Addr::v(p, 8), b: Opnd::I(0), mem: Mem::Any };
        self.b.inst(Inst::Exit { c, to: some });
        self.b.jump(next);
        self.b.begin(some);
        self.b.call_unit(Rt::wr_weak_clear.sym(), vec![Arg::V(p)]);
        self.b.jump(next);
        self.b.begin(next);
    }

    fn drop_class(&mut self, c: ClassId, me: Sym) {
        let u = self.u;
        let class = &u.p.classes[c.0 as usize];
        let object = u.lay.class(c);
        let own = u.p.types.find(&Type::Class(c));
        let deep = class.fields.iter().any(|f| {
            let reach = &u.t.reach[f.ty.0 as usize];
            own.is_some_and(|t| reach.contains(t.0 as usize)) || u.reaches_base(reach, c)
        });
        let weak = u.t.weak[c.0 as usize];
        let p = self.b.param(Class::Int);
        // First of all: nobody may find the object while its release is put off.
        if weak {
            self.clear_weak(p);
        }
        if deep {
            self.enter(p, me);
        }
        if let (Some(del), Some(made)) = (class.del, u.lay.made(c)) {
            let (run, rest) = (self.b.block(), self.b.block());
            let c = Cmp::Mem { cc: Cc::Ne, k: Kind::U8, a: Addr::v(p, made as i32), b: Opnd::I(0), mem: Mem::Field };
            self.b.branch(c, run, rest);
            self.b.begin(run);
            // The object is alive again while __del__ runs, and stays so if it stored `self`.
            self.b.store(Kind::U32, Addr::v(p, 0), Opnd::I(1), Mem::Any);
            // It can run while an error is on its way, which its own calls must not mistake for theirs.
            let error = Addr::sym(Rt::wr_err.sym(), 0);
            let saved = self.b.load(Kind::I64, error, Mem::Global);
            self.b.store(Kind::I64, error, Opnd::I(0), Mem::Global);
            self.b.call_unit(Sym::Fun(del.0), vec![Arg::V(p)]);
            if u.p.funcs[del.0 as usize].raises {
                let bad = self.b.cold_block();
                let c = Cmp::Mem { cc: Cc::Ne, k: Kind::I64, a: error, b: Opnd::I(0), mem: Mem::Global };
                self.b.inst(Inst::Exit { c, to: bad });
                let here = self.b.current();
                self.b.begin(bad);
                self.b.call_unit(u.gen(Gen::Uncaught), vec![]);
                self.b.term(Term::Never);
                self.b.resume(here);
            }
            self.b.store(Kind::I64, error, Opnd::V(saved), Mem::Global);
            let n = self.b.load(Kind::U32, Addr::v(p, 0), Mem::Any);
            let n = self.b.bin(IntOp::Sub, W::W32, n, Opnd::I(1));
            self.b.store(Kind::U32, Addr::v(p, 0), Opnd::V(n), Mem::Any);
            let (kept, gone) = (self.b.cold_block(), self.b.block());
            self.b.branch(Cmp::Int { cc: Cc::Ne, w: W::W32, a: n, b: Opnd::I(0) }, kept, gone);
            self.b.begin(kept);
            self.leave(deep);
            self.b.begin(gone);
            if weak {
                self.clear_weak(p);
            }
            self.b.jump(rest);
            self.b.begin(rest);
        }
        for (f, off) in class.fields.iter().zip(&object.fields).filter(|(f, _)| u.t.is_rc(f.ty)) {
            self.release_at(&u.lay.of(f.ty), Addr::v(p, *off as i32), Mem::Field, true);
        }
        self.free(p, object.size);
        self.leave(deep);
    }

    fn drop_enum(&mut self, id: EnumId, me: Sym) {
        let u = self.u;
        let e = &u.p.enums[id.0 as usize];
        let own = u.p.types.find(&Type::Enum(id));
        let deep = e.variants.iter().flat_map(|v| &v.fields).any(|f| {
            own.is_some_and(|t| u.t.reach[f.ty.0 as usize].contains(t.0 as usize))
        });
        let p = self.b.param(Class::Int);
        if deep {
            self.enter(p, me);
        }
        let end = self.b.block();
        let tag = self.b.load(Kind::U32, Addr::v(p, 4), Mem::Const);
        // Values without payload are static and never end.
        let variants: Vec<usize> = (0..e.variants.len()).filter(|i| !e.variants[*i].fields.is_empty()).collect();
        for (n, &i) in variants.iter().enumerate() {
            let (here, next) = (self.b.block(), self.b.block());
            if n + 1 == variants.len() {
                self.b.jump(here);
            } else {
                let c = Cmp::Int { cc: Cc::Eq, w: W::W32, a: tag, b: Opnd::I(i as i32) };
                self.b.branch(c, here, next);
            }
            self.b.begin(here);
            let object = u.lay.variant(id, i as u32);
            for (f, off) in e.variants[i].fields.iter().zip(&object.fields).filter(|(f, _)| u.t.is_rc(f.ty)) {
                self.release_at(&u.lay.of(f.ty), Addr::v(p, *off as i32), Mem::Const, true);
            }
            self.free(p, object.size);
            self.b.jump(end);
            self.b.begin(next);
        }
        self.b.jump(end);
        self.b.begin(end);
        self.leave(deep);
    }

    fn drop_closure(&mut self, id: FuncId, me: Sym) {
        let u = self.u;
        let f = &u.p.funcs[id.0 as usize];
        let object = u.lay.closure(f);
        // A function that wraps a function that wraps a function ...
        let deep = f.captures.iter().any(|c| {
            let reach = &u.t.reach[f.locals[c.0 as usize].ty.0 as usize];
            reach.iter().any(|t| matches!(u.t.get(TypeId(t as u32)), Type::Func { .. }))
        });
        let p = self.b.param(Class::Int);
        if deep {
            self.enter(p, me);
        }
        for (c, off) in f.captures.iter().zip(&object.fields) {
            let (l, a) = (&f.locals[c.0 as usize], Addr::v(p, *off as i32));
            if l.boxed {
                let cell = self.b.load(Kind::I64, a, Mem::Const);
                let drop = u.drop_cell(l.ty);
                self.b.inst(Inst::Release { p: cell, null: false, fixed: false, drop });
            } else if u.t.is_rc(l.ty) {
                self.release_at(&u.lay.of(l.ty), a, Mem::Const, true);
            }
        }
        self.free(p, object.size);
        self.leave(deep);
    }

    /// Counts one more or one less for the references in the parts at some offsets from `p`.
    fn count_parts(&mut self, parts: &[(TypeId, u32)], p: V, more: bool) {
        for (t, off) in parts.iter().filter(|(t, _)| self.u.t.is_rc(*t)) {
            let l = self.u.lay.of(*t);
            let a = Addr::v(p, *off as i32);
            if more {
                let x = self.load(&l, a, Mem::Elem);
                self.retain(&l, &x);
            } else {
                self.release_at(&l, a, Mem::Elem, true);
            }
        }
    }

    // ------------------------------------------------------------ adapters

    /// Hashing and comparing keys: the runtime has addresses, the functions of the program take values.
    fn key_op(&mut self, k: TypeId, f: FuncId, n: usize) {
        debug_assert!(self.u.key_way(k) == KeyWay::User);
        let l = self.u.lay.of(k);
        let keys: Vec<V> = (0..n).map(|_| self.b.param(Class::Int)).collect();
        let mut args = vec![];
        for p in keys {
            for x in self.load(&l, Addr::v(p, 0), Mem::Elem).iter() {
                args.push(self.arg(*x));
            }
        }
        self.tail(Callee::Sym(Sym::Fun(f.0)), args, vec![Class::Int]);
    }

    /// The value `f` of a function gets itself as first argument, the function does not know about it. Arguments are
    /// borrowed here, but the function can want to own them.
    fn thunk(&mut self, id: FuncId) {
        let u = self.u;
        let f = &u.p.funcs[id.0 as usize];
        let mut args = vec![];
        let big = u.is_big(f.ret);
        if big {
            args.push(Arg::V(self.b.param(Class::Int)));
        }
        self.b.param(Class::Int);
        for (i, l) in f.params.iter().enumerate() {
            let l = u.lay.of(f.locals[l.0 as usize].ty);
            let x: Xs = l.leaves.iter().map(|l| X::V(self.b.param(l.kind.class()))).collect();
            if u.owned[id.0 as usize].contains(i) {
                self.retain(&l, &x);
            }
            for x in x.iter() {
                args.push(self.arg(*x));
            }
        }
        let rets = if big { vec![] } else { u.lay.of(f.ret).leaves.iter().map(|l| l.kind.class()).collect() };
        self.tail(Callee::Sym(Sym::Fun(id.0)), args, rets);
    }

    // ------------------------------------------------------- start and end

    /// Value of a global variable that can be read before it was assigned.
    fn natural(&mut self, t: TypeId) -> Xs {
        let u = self.u;
        match u.t.get(t) {
            Type::Str => Xs::one(X::I(address(u.data.borrow_mut().text("")))),
            Type::List(e) => {
                let args = vec![Arg::Int(0), Arg::Int(u.lay.of(*e).size as i64)];
                Xs::one(X::V(self.b.call_int(Rt::wrk_list_new.sym(), args)))
            }
            Type::Dict(..) | Type::Set(_) => Xs::one(X::V(self.b.call_int(Rt::wrk_table_new.sym(), vec![]))),
            Type::Tuple(ts) => self.natural_parts(ts.iter().copied()),
            Type::Struct(s) => self.natural_parts(u.p.structs[s.0 as usize].fields.iter().map(|f| f.ty)),
            _ => self.zeros(t),
        }
    }

    fn natural_parts(&mut self, ts: impl Iterator<Item = TypeId>) -> Xs {
        let mut xs = Xs::new();
        for t in ts {
            self.natural(t).iter().for_each(|x| xs.push(*x));
        }
        xs
    }

    fn zeros(&self, t: TypeId) -> Xs {
        self.u.lay.of(t).leaves.iter().map(|l| zero(l.kind)).collect()
    }

    fn run(&mut self) {
        let u = self.u;
        let place = |i: usize| Addr::sym(Sym::Data(u.globals[i].at), 0);
        let counted: Vec<(usize, &Global)> =
            u.p.globals.iter().enumerate().filter(|(_, g)| u.t.is_rc(g.ty)).collect();
        for (i, g) in counted.iter().filter(|(_, g)| !g.needs_check) {
            let x = self.natural(g.ty);
            self.store(&u.lay.of(g.ty), place(*i), &x, Mem::Global);
        }
        self.b.call_unit(Sym::Fun(u.p.main.0), vec![]);
        if counted.is_empty() {
            return self.b.term(Term::Ret(vec![]));
        }
        self.b.store(Kind::U8, Addr::sym(Rt::wr_ending.sym(), 0), Opnd::I(1), Mem::Global);
        // `__del__` can still look at globals, so what it cannot be part of goes last, and a variable is
        // cleared before its value goes away.
        let (first, last): (Vec<&(usize, &Global)>, Vec<&(usize, &Global)>) =
            counted.iter().rev().partition(|(_, g)| u.t.observable[g.ty.0 as usize]);
        for (i, g) in first.into_iter().chain(last) {
            let l = u.lay.of(g.ty);
            let old = self.load(&l, place(*i), Mem::Global);
            if let Some(set) = u.globals[*i].set {
                self.b.store(Kind::U8, Addr::sym(Sym::Data(set), 0), Opnd::I(0), Mem::Global);
            }
            let end = if g.needs_check { self.zeros(g.ty) } else { self.natural(g.ty) };
            self.store(&l, place(*i), &end, Mem::Global);
            self.release(&l, &old, true);
        }
        for (i, g) in counted.iter().rev().filter(|(_, g)| !g.needs_check) {
            self.release_at(&u.lay.of(g.ty), place(*i), Mem::Global, true);
        }
        self.b.term(Term::Ret(vec![]));
    }

    fn uncaught(&mut self) {
        if let Some(report) = self.u.p.uncaught {
            let error = Addr::sym(Rt::wr_err.sym(), 0);
            let e = self.b.load(Kind::I64, error, Mem::Global);
            self.b.store(Kind::I64, error, Opnd::I(0), Mem::Global);
            self.b.call_unit(Sym::Fun(report.0), vec![Arg::V(e)]);
        }
        self.b.call_unit(Rt::wr_exit.sym(), vec![Arg::Int(1)]);
        self.b.term(Term::Never);
    }
}
