//! Random programs that modify structs in every possible way, against an interpreter that copies at
//! every read. This checks the analysis that leaves out most copies in JavaScript.

use crate::tests::*;
use std::cell::RefCell;
use std::rc::Rc;
use wear_ir::*;
use BinOp as B;
use Builtin as F;
use ExprKind as E;
use StmtKind as S;

// ------------------------------------------------------------- interpreter

#[derive(Clone, Debug)]
enum V {
    Unit,
    Int(i128),
    Bool(bool),
    None,
    Items(Vec<V>),
    Ref(Rc<RefCell<Vec<V>>>),
    Enum(u32, Vec<V>),
    Closure(FuncId, Vec<Place>),
}

impl V {
    fn int(&self) -> i128 {
        match self {
            V::Int(v) => *v,
            v => panic!("{v:?} is no int"),
        }
    }
    fn list(&self) -> Rc<RefCell<Vec<V>>> {
        match self {
            V::Ref(r) => r.clone(),
            v => panic!("{v:?} is no reference"),
        }
    }
}

/// A variable, or an element or field of a reference, and the way to a part of it.
#[derive(Clone, Debug)]
struct Place {
    home: Rc<RefCell<Vec<V>>>,
    slot: usize,
    path: Vec<usize>,
}

impl Place {
    fn new(v: V) -> Place {
        Place { home: Rc::new(RefCell::new(vec![v])), slot: 0, path: vec![] }
    }
    fn with<R>(&self, f: impl FnOnce(&mut V) -> R) -> R {
        let mut home = self.home.borrow_mut();
        let mut v = &mut home[self.slot];
        for i in &self.path {
            let V::Items(items) = v else { panic!("no struct at {self:?}") };
            v = &mut items[*i];
        }
        f(v)
    }
    fn get(&self) -> V {
        self.with(|v| v.clone())
    }
    fn set(&self, new: V) {
        self.with(|v| *v = new);
    }
}

struct Machine<'p> {
    p: &'p Program,
    out: String,
}

type Frame = Vec<Option<Place>>;

impl Machine<'_> {
    fn call(&mut self, f: FuncId, args: Vec<Place>, captured: &[Place]) -> V {
        let func = &self.p.funcs[f.0 as usize];
        let mut frame: Frame = vec![None; func.locals.len()];
        for (l, a) in func.params.iter().zip(args) {
            frame[l.0 as usize] = Some(a);
        }
        for (l, a) in func.captures.iter().zip(captured) {
            frame[l.0 as usize] = Some(a.clone());
        }
        self.block(&func.body, &mut frame).unwrap_or(V::Unit)
    }

    /// The value of a `return`.
    fn block(&mut self, b: &[Stmt], f: &mut Frame) -> Option<V> {
        for s in b {
            match &s.kind {
                S::Let(l, Some(e)) => {
                    let v = self.expr(e, f);
                    f[l.0 as usize] = Some(Place::new(v));
                }
                S::Assign(place, e) => {
                    let place = self.place(place, f);
                    let v = self.expr(e, f);
                    place.set(v);
                }
                S::OpAssign(place, _, e) => {
                    let place = self.place(place, f);
                    let old = place.get().int();
                    let v = self.expr(e, f).int();
                    place.set(V::Int(old + v));
                }
                S::Expr(e) => {
                    self.expr(e, f);
                }
                S::If(c, a, b) => {
                    let V::Bool(c) = self.expr(c, f) else { panic!() };
                    if let Some(v) = self.block(if c { a } else { b }, f) {
                        return Some(v);
                    }
                }
                S::ForRange { var, start, end, step: 1, body } => {
                    let (a, b) = (self.expr(start, f).int(), self.expr(end, f).int());
                    for i in a..b {
                        f[var.0 as usize] = Some(Place::new(V::Int(i)));
                        if let Some(v) = self.block(body, f) {
                            return Some(v);
                        }
                    }
                }
                S::Return(Some(e)) => return Some(self.expr(e, f)),
                S::Print { parts, .. } => {
                    let v = self.expr(&parts[0], f).int();
                    self.out.push_str(&format!("{v}\n"));
                }
                s => panic!("{s:?}"),
            }
        }
        None
    }

    fn place(&mut self, e: &Expr, f: &mut Frame) -> Place {
        match &e.kind {
            E::Local(l) => f[l.0 as usize].clone().unwrap(),
            E::Field(b, i) if matches!(self.p.types.get(b.ty), Type::Struct(_)) => {
                let mut p = self.place(b, f);
                p.path.push(*i as usize);
                p
            }
            E::Field(b, i) => Place { home: self.expr(b, f).list(), slot: *i as usize, path: vec![] },
            E::Index { list, index, .. } => {
                let home = self.expr(list, f).list();
                Place { home, slot: self.expr(index, f).int() as usize, path: vec![] }
            }
            // A temporary.
            _ => Place::new(self.expr(e, f)),
        }
    }

    fn items(&mut self, args: &[Expr], f: &mut Frame) -> Vec<V> {
        args.iter().map(|a| self.expr(a, f)).collect()
    }

    fn expr(&mut self, e: &Expr, f: &mut Frame) -> V {
        match &e.kind {
            E::Int(v) => V::Int(*v),
            E::None => V::None,
            E::Some(v) => self.expr(v, f),
            E::Unwrap { expr, .. } => self.expr(expr, f),
            E::IsNone(v) => V::Bool(matches!(self.expr(v, f), V::None)),
            E::Local(_) | E::Index { .. } => self.place(e, f).get(),
            E::Field(..) => self.place(e, f).get(),
            E::TupleField(t, i) => {
                let V::Items(items) = self.expr(t, f) else { panic!() };
                items[*i as usize].clone()
            }
            E::Binary(op, a, b) => {
                let (a, b) = (self.expr(a, f).int(), self.expr(b, f).int());
                match op {
                    B::Add => V::Int(a + b),
                    B::Sub => V::Int(a - b),
                    B::Eq => V::Bool(a == b),
                    B::Lt => V::Bool(a < b),
                    _ => panic!(),
                }
            }
            E::Cond(c, a, b) => {
                let V::Bool(c) = self.expr(c, f) else { panic!() };
                self.expr(if c { a } else { b }, f)
            }
            E::Block(stmts, v) => {
                assert!(self.block(stmts, f).is_none());
                self.expr(v, f)
            }
            E::StructLit(_, args) | E::TupleLit(args) => V::Items(self.items(args, f)),
            E::ListLit(args) => V::Ref(Rc::new(RefCell::new(self.items(args, f)))),
            E::EnumLit(_, tag, args) => V::Enum(*tag, self.items(args, f)),
            E::EnumTag(v) => match self.expr(v, f) {
                V::Enum(tag, _) => V::Int(tag as i128),
                _ => panic!(),
            },
            E::EnumField(v, _, i) => match self.expr(v, f) {
                V::Enum(_, items) => items[*i as usize].clone(),
                _ => panic!(),
            },
            E::New(c) => V::Ref(Rc::new(RefCell::new(vec![V::Unit; self.p.classes[c.0 as usize].fields.len()]))),
            E::Closure { func, captures } => {
                V::Closure(*func, captures.iter().map(|l| f[l.0 as usize].clone().unwrap()).collect())
            }
            E::CallClosure(c, args) => {
                let V::Closure(func, captured) = self.expr(c, f) else { panic!() };
                let args = self.items(args, f).into_iter().map(Place::new).collect();
                self.call(func, args, &captured)
            }
            E::Call(g, args) => {
                let inout = self.p.funcs[g.0 as usize].self_inout;
                let args = args
                    .iter()
                    .enumerate()
                    .map(|(i, a)| if i == 0 && inout { self.place(a, f) } else { Place::new(self.expr(a, f)) })
                    .collect();
                self.call(*g, args, &[])
            }
            E::Builtin(b, args) => {
                let args = self.items(args, f);
                let list = args[0].list();
                match b {
                    F::ListPush => {
                        list.borrow_mut().push(args[1].clone());
                        V::Unit
                    }
                    F::ListPop => list.borrow_mut().pop().unwrap(),
                    F::ListCopy => V::Ref(Rc::new(RefCell::new(list.borrow().clone()))),
                    F::ListConcat => {
                        let mut all = list.borrow().clone();
                        all.extend(args[1].list().borrow().iter().cloned());
                        V::Ref(Rc::new(RefCell::new(all)))
                    }
                    F::ListReverse => {
                        list.borrow_mut().reverse();
                        V::Unit
                    }
                    _ => panic!(),
                }
            }
            k => panic!("{k:?}"),
        }
    }
}

// --------------------------------------------------------------- generator

struct Types {
    p: TypeId,
    q: TypeId,
    ps: TypeId,
    qs: TypeId,
    obj: TypeId,
    maybe: TypeId,
    tuple: TypeId,
    data: TypeId,
    f: TypeId,
}

/// Variables of one function that is being generated.
struct Scope {
    body: Body,
    vars: Vec<Expr>,
    /// Inside a method that modifies its receiver: no access to anything shared.
    pure: bool,
}

struct Gen {
    r: u64,
    t: Types,
    prog: Prog,
    /// Finished functions.
    funcs: Vec<FuncId>,
}

impl Gen {
    fn next(&mut self, n: usize) -> usize {
        self.r ^= self.r << 13;
        self.r ^= self.r >> 7;
        self.r ^= self.r << 17;
        (self.r >> 11) as usize % n
    }

    fn var(&mut self, s: &Scope, ty: TypeId) -> Option<Expr> {
        let list: Vec<&Expr> = s.vars.iter().filter(|v| v.ty == ty).collect();
        if list.is_empty() {
            return None;
        }
        let i = self.next(list.len());
        Some(list[i].clone())
    }

    /// A place that can be assigned.
    fn place(&mut self, s: &mut Scope, ty: TypeId) -> Option<Expr> {
        let t = &self.t;
        let (p, q, ps, qs, obj) = (t.p, t.q, t.ps, t.qs, t.obj);
        for _ in 0..4 {
            let found = match self.next(5) {
                0 | 1 => self.var(s, ty),
                2 if ty == INT => self.place(s, p).map(|b| field(b, 0, INT)),
                2 if ty == p => self.place(s, q).map(|b| field(b, 0, p)),
                3 if ty == INT => self.place(s, q).map(|b| field(b, 1, INT)),
                3 if ty == p => self.var(s, ps).map(|l| index(l, int(self.next(2) as i128), p)),
                3 if ty == q => self.var(s, qs).map(|l| index(l, int(self.next(2) as i128), q)),
                4 if ty == p => self.var(s, obj).map(|o| field(o, 0, p)),
                4 if ty == q => self.var(s, obj).map(|o| field(o, 1, q)),
                _ => None,
            };
            if found.is_some() {
                return found;
            }
        }
        None
    }

    fn call(&mut self, s: &mut Scope, ty: TypeId, depth: usize) -> Option<Expr> {
        let list: Vec<FuncId> = self
            .funcs
            .iter()
            .copied()
            .filter(|f| {
                let f = &self.prog.p.funcs[f.0 as usize];
                f.ret == ty && !(s.pure && f.params.iter().any(|l| self.shared(f.locals[l.0 as usize].ty)))
            })
            .collect();
        if list.is_empty() {
            return None;
        }
        let g = list[self.next(list.len())];
        let func = &self.prog.p.funcs[g.0 as usize];
        let inout = func.self_inout;
        let types: Vec<TypeId> = func.params.iter().map(|l| func.locals[l.0 as usize].ty).collect();
        let mut args = vec![];
        for (i, t) in types.into_iter().enumerate() {
            args.push(if i == 0 && inout { self.place(s, t)? } else { self.expr(s, t, depth) });
        }
        Some(e(E::Call(g, args), ty))
    }

    fn shared(&self, ty: TypeId) -> bool {
        [self.t.ps, self.t.qs, self.t.obj, self.t.f].contains(&ty)
    }

    fn expr(&mut self, s: &mut Scope, ty: TypeId, depth: usize) -> Expr {
        if depth > 0 {
            for _ in 0..3 {
                if let Some(e) = self.try_expr(s, ty, depth - 1) {
                    return e;
                }
            }
        }
        if self.next(3) > 0 {
            if let Some(v) = self.var(s, ty) {
                return v;
            }
        }
        let t = &self.t;
        let (p, q, ps, qs, obj, maybe, tuple, data) = (t.p, t.q, t.ps, t.qs, t.obj, t.maybe, t.tuple, t.data);
        let n = self.next(50) as i128;
        let new_p = |n: i128| e(E::StructLit(StructId(0), vec![int(n)]), p);
        let new_q = |n: i128| e(E::StructLit(StructId(1), vec![new_p(n), int(n + 1)]), q);
        match ty {
            _ if ty == INT => int(n),
            _ if ty == p => new_p(n),
            _ if ty == q => new_q(n),
            _ if ty == ps => {
                let items = (0..3).map(|_| self.expr(s, p, depth.min(1))).collect();
                e(E::ListLit(items), ps)
            }
            _ if ty == qs => {
                let items = (0..3).map(|_| self.expr(s, q, depth.min(1))).collect();
                e(E::ListLit(items), qs)
            }
            _ if ty == obj => {
                let o = s.body.local("o", obj);
                let (a, b, c) = (self.expr(s, p, 0), self.expr(s, q, 0), self.expr(s, tuple, 0));
                let stmts = vec![
                    let_(&o, e(E::New(ClassId(1)), obj)),
                    assign(field(o.clone(), 0, p), a),
                    assign(field(o.clone(), 1, q), b),
                    assign(field(o.clone(), 2, tuple), c),
                ];
                block(stmts, o)
            }
            _ if ty == maybe => {
                let v = self.expr(s, p, 0);
                e(E::Some(bx(v)), maybe)
            }
            _ if ty == tuple => {
                let v = self.expr(s, p, 0);
                e(E::TupleLit(vec![v, int(n)]), tuple)
            }
            _ if ty == data => {
                let v = self.expr(s, p, 0);
                e(E::EnumLit(EnumId(0), 1, vec![v]), data)
            }
            _ => panic!("no value of {ty:?}"),
        }
    }

    fn try_expr(&mut self, s: &mut Scope, ty: TypeId, depth: usize) -> Option<Expr> {
        let t = &self.t;
        let (p, q, ps, qs, obj, maybe, tuple, data, f) = (t.p, t.q, t.ps, t.qs, t.obj, t.maybe, t.tuple, t.data, t.f);
        let is_none = |v: &Expr| e(E::IsNone(bx(v.clone())), BOOL);
        Some(match self.next(10) {
            0 | 1 => self.call(s, ty, depth)?,
            2 => {
                let c = self.expr(s, INT, depth);
                let (a, b) = (self.expr(s, ty, depth), self.expr(s, ty, depth));
                e(E::Cond(bx(bin(B::Lt, c, int(20))), bx(a), bx(b)), ty)
            }
            3 => {
                let vars = s.vars.len();
                let stmts = (0..1 + self.next(2)).filter_map(|_| self.stmt(s, 1, false)).collect();
                let v = self.expr(s, ty, depth);
                s.vars.truncate(vars);
                block(stmts, v)
            }
            4 if ty == INT => {
                let v = self.expr(s, p, depth);
                field(v, 0, INT)
            }
            5 if ty == INT => bin(B::Add, self.expr(s, INT, depth), self.expr(s, INT, depth)),
            6 if ty == INT => {
                let c = self.var(s, f)?;
                let v = self.expr(s, p, depth);
                field(e(E::CallClosure(bx(c), vec![v]), p), 0, INT)
            }
            4 if ty == p => {
                let v = self.expr(s, q, depth);
                field(v, 0, p)
            }
            5 if ty == p => {
                let c = self.var(s, f)?;
                let v = self.expr(s, p, depth);
                e(E::CallClosure(bx(c), vec![v]), p)
            }
            6 if ty == p => {
                let v = self.var(s, maybe)?;
                let b = self.expr(s, p, depth);
                e(E::Cond(bx(is_none(&v)), bx(b), bx(e(E::Unwrap { expr: bx(v), checked: false }, p))), p)
            }
            7 if ty == p => {
                let v = self.call(s, tuple, depth).unwrap_or(self.expr(s, tuple, depth));
                e(E::TupleField(bx(v), 0), p)
            }
            8 if ty == p => {
                let v = self.var(s, data)?;
                let b = self.expr(s, p, depth);
                let some = bin(B::Eq, e(E::EnumTag(bx(v.clone())), INT), int(1));
                e(E::Cond(bx(some), bx(e(E::EnumField(bx(v), 1, 0), p)), bx(b)), p)
            }
            9 if ty == p || ty == q => {
                let list = if ty == p { ps } else { qs };
                let xs = self.var(s, list)?;
                let v = self.expr(s, ty, depth);
                let push = run(call(F::ListPush, vec![xs.clone(), v], UNIT));
                block(vec![push], call(F::ListPop, vec![xs], ty))
            }
            4 if ty == q => {
                let (a, b) = (self.expr(s, p, depth), self.expr(s, INT, depth));
                e(E::StructLit(StructId(1), vec![a, b]), q)
            }
            7 | 8 if ty == p || ty == q || ty == INT => self.place(s, ty)?,
            4 if ty == ps || ty == qs => {
                let v = self.expr(s, ty, depth);
                call(F::ListCopy, vec![v], ty)
            }
            5 if ty == ps || ty == qs => {
                let (a, b) = (self.expr(s, ty, 0), self.expr(s, ty, depth));
                call(F::ListConcat, vec![a, b], ty)
            }
            4 if ty == maybe => e(E::None, maybe),
            5 if ty == maybe => {
                let v = self.expr(s, p, depth);
                e(E::Some(bx(v)), maybe)
            }
            5 | 6 if ty == tuple => field(self.var(s, obj)?, 2, tuple),
            4 if ty == tuple => {
                let v = self.expr(s, p, depth);
                e(E::TupleLit(vec![v, int(3)]), tuple)
            }
            4 if ty == data => e(E::EnumLit(EnumId(0), 0, vec![]), data),
            5 if ty == data => {
                let v = self.expr(s, p, depth);
                e(E::EnumLit(EnumId(0), 1, vec![v]), data)
            }
            _ if ty == obj => self.var(s, obj)?,
            _ => return None,
        })
    }

    fn any_type(&mut self, s: &Scope) -> TypeId {
        let t = &self.t;
        let value = [INT, t.p, t.q, t.p, t.q, t.maybe, t.tuple, t.data];
        let all = [INT, t.p, t.q, t.p, t.q, t.maybe, t.tuple, t.data, t.ps, t.ps, t.qs, t.obj, t.obj];
        if s.pure {
            value[self.next(value.len())]
        } else {
            all[self.next(all.len())]
        }
    }

    fn block(&mut self, s: &mut Scope, n: usize, depth: usize, returns: bool) -> Vec<Stmt> {
        let vars = s.vars.len();
        let out = (0..n).filter_map(|_| self.stmt(s, depth, returns)).collect();
        s.vars.truncate(vars);
        out
    }

    fn stmt(&mut self, s: &mut Scope, depth: usize, returns: bool) -> Option<Stmt> {
        let t = &self.t;
        let (p, q, ps, qs, f) = (t.p, t.q, t.ps, t.qs, t.f);
        Some(match self.next(if depth > 0 { 16 } else { 12 }) {
            0..=2 => {
                let ty = self.any_type(s);
                let v = self.expr(s, ty, depth);
                let l = s.body.local("v", ty);
                s.vars.push(l.clone());
                let_(&l, v)
            }
            3 | 4 => {
                let ty = [INT, p, q][self.next(3)];
                let place = self.place(s, ty)?;
                assign(place, self.expr(s, ty, depth))
            }
            5..=7 => {
                let place = self.place(s, INT)?;
                // Whether the element is found before or after the operand is evaluated is left open.
                ex(S::OpAssign(place, B::Add, int(1 + self.next(5) as i128)))
            }
            8 => {
                let ty = [INT, p][self.next(2)];
                run(self.call(s, ty, depth)?)
            }
            9 | 10 => {
                let v = self.expr(s, INT, depth);
                ex(S::Print { parts: vec![v, text("\n")], stderr: false })
            }
            11 if !s.pure => {
                let ty = [ps, qs][self.next(2)];
                let xs = self.var(s, ty)?;
                match self.next(3) {
                    0 => run(call(F::ListReverse, vec![xs], UNIT)),
                    _ => {
                        let v = self.expr(s, if ty == ps { p } else { q }, depth);
                        run(call(F::ListPush, vec![xs, v], UNIT))
                    }
                }
            }
            12 => {
                let c = bin(B::Lt, self.expr(s, INT, 0), int(25));
                let (n, m) = (1 + self.next(3), self.next(3));
                ex(S::If(c, self.block(s, n, depth - 1, returns), self.block(s, m, depth - 1, returns)))
            }
            13 => {
                let i = s.body.local("i", INT);
                let n = 1 + self.next(3);
                let body = self.block(s, n, depth - 1, returns);
                for_(&i, int(0), int(2), 1, body)
            }
            14 if returns => {
                let ty = s.body.f.ret;
                ret(self.expr(s, ty, depth))
            }
            15 if !s.pure => {
                // A closure that uses some of the variables.
                let mut inner = Scope { body: Body::new("closure", &[("a", p)], p), vars: vec![], pure: false };
                inner.body.f.is_closure = true;
                inner.vars.push(e(E::Local(LocalId(0)), p));
                let mut captures = vec![];
                for _ in 0..1 + self.next(3) {
                    if s.vars.is_empty() {
                        break;
                    }
                    let v = s.vars[self.next(s.vars.len())].clone();
                    if v.ty == f || captures.contains(&id(&v)) {
                        continue;
                    }
                    captures.push(id(&v));
                    s.body.f.locals[id(&v).0 as usize].boxed = true;
                    let l = inner.body.local("c", v.ty);
                    inner.body.f.locals.last_mut().unwrap().boxed = true;
                    inner.body.f.captures.push(id(&l));
                    inner.vars.push(l);
                }
                let n = 1 + self.next(3);
                let func = self.finish(inner, n);
                let l = s.body.local("f", f);
                s.vars.push(l.clone());
                let_(&l, e(E::Closure { func, captures }, f))
            }
            _ => return None,
        })
    }

    fn finish(&mut self, mut s: Scope, n: usize) -> FuncId {
        let mut body: Vec<Stmt> = (0..n).filter_map(|_| self.stmt(&mut s, 2, true)).collect();
        let ty = s.body.f.ret;
        body.push(ret(self.expr(&mut s, ty, 1)));
        s.body.f.body = body;
        self.prog.func(s.body)
    }

    fn function(&mut self, i: usize) {
        let inout = i % 3 == 0;
        let (p, q) = (self.t.p, self.t.q);
        let t = &self.t;
        let all = [INT, p, q, p, q, t.maybe, t.tuple, t.tuple, t.data, t.ps, t.obj];
        let ret = all[self.next(if inout { 9 } else { 11 })];
        let mut s = Scope { body: Body::new(&format!("f{i}"), &[], ret), vars: vec![], pure: inout };
        s.body.f.self_inout = inout;
        for k in 0..1 + self.next(3) {
            let ty = if k == 0 && inout { [p, q][self.next(2)] } else { self.any_type(&s) };
            let l = s.body.local("p", ty);
            s.body.f.params.push(id(&l));
            s.vars.push(l);
        }
        let n = 1 + self.next(5);
        let f = self.finish(s, n);
        self.funcs.push(f);
    }
}

fn ex(kind: StmtKind) -> Stmt {
    crate::tests::s(kind)
}

fn program(seed: u64) -> Prog {
    let mut prog = Prog::new();
    let (_, p) = prog.strukt("P", &[("x", INT)]);
    let (_, q) = prog.strukt("Q", &[("p", p), ("y", INT)]);
    let t = Types {
        p,
        q,
        ps: prog.list(p),
        qs: prog.list(q),
        obj: prog.ty(Type::Class(ClassId(1))),
        maybe: prog.ty(Type::Optional(p)),
        tuple: prog.ty(Type::Tuple(vec![p, INT])),
        data: prog.ty(Type::Enum(EnumId(0))),
        f: prog.ty(Type::Func { params: vec![p], ret: p }),
    };
    prog.p.classes.push(Class {
        name: "Obj".into(),
        symbol: "Obj".into(),
        base: None,
        fields: vec![
            Field { name: "p".into(), ty: p },
            Field { name: "q".into(), ty: q },
            Field { name: "t".into(), ty: t.tuple },
        ],
        vtable: vec![],
        del: None,
    });
    prog.p.enums.push(Enum {
        name: "Data".into(),
        symbol: "Data".into(),
        variants: vec![
            Variant { name: "A".into(), fields: vec![] },
            Variant { name: "B".into(), fields: vec![Field { name: "p".into(), ty: p }] },
        ],
    });
    let mut g = Gen { r: 0x9e3779b97f4a7c15 ^ seed.wrapping_mul(0xbf58476d1ce4e5b9), t, prog, funcs: vec![] };
    for i in 0..6 {
        g.function(i);
    }
    let mut main = Scope { body: Body::new("main", &[], UNIT), vars: vec![], pure: false };
    let mut body = vec![];
    for ty in [g.t.p, g.t.q, g.t.ps, g.t.qs, g.t.obj, g.t.ps, g.t.maybe, g.t.data] {
        let v = g.expr(&mut main, ty, 1);
        let l = main.body.local("m", ty);
        main.vars.push(l.clone());
        body.push(let_(&l, v));
    }
    for _ in 0..25 {
        body.extend(g.stmt(&mut main, 2, false));
    }
    // Everything that is left at the end.
    let (p, q, ps, qs, obj) = (g.t.p, g.t.q, g.t.ps, g.t.qs, g.t.obj);
    let mut last = vec![];
    for v in main.vars.clone() {
        let x = |v: Expr| field(v, 0, INT);
        match v.ty {
            t if t == p => last.push(x(v)),
            t if t == q => last.extend([x(field(v.clone(), 0, p)), field(v, 1, INT)]),
            t if t == ps => last.extend((0..2).map(|i| x(index(v.clone(), int(i), p)))),
            t if t == qs => last.extend((0..2).map(|i| x(field(index(v.clone(), int(i), q), 0, p)))),
            t if t == obj => {
                let part = e(E::TupleField(bx(field(v.clone(), 2, g.t.tuple)), 0), p);
                last.extend([x(field(v.clone(), 0, p)), x(field(field(v, 1, q), 0, p)), x(part)]);
            },
            _ => {}
        }
    }
    body.extend(last.into_iter().map(show));
    main.body.f.body = body;
    g.prog.finish(main.body)
}

/// Smaller programs for finding out what is wrong: every step removes a statement or puts a part of
/// an expression in the place of the whole.
mod shrink {
    use super::*;

    /// Calls `f` for all blocks and expressions until it returns true.
    fn block(b: &mut Vec<Stmt>, f: &mut dyn FnMut(Node) -> bool) -> bool {
        if f(Node::Block(b)) {
            return true;
        }
        b.iter_mut().any(|s| match &mut s.kind {
            S::Let(_, Some(e)) | S::Expr(e) | S::Return(Some(e)) => expr(e, f),
            S::Assign(a, b) | S::OpAssign(a, _, b) => expr(a, f) || expr(b, f),
            S::If(c, a, b) => expr(c, f) || block(a, f) || block(b, f),
            S::ForRange { body, .. } => block(body, f),
            S::Print { parts, .. } => expr(&mut parts[0], f),
            _ => false,
        })
    }

    pub enum Node<'a> {
        Block(&'a mut Vec<Stmt>),
        Expr(&'a mut Expr),
    }

    fn expr(e: &mut Expr, f: &mut dyn FnMut(Node) -> bool) -> bool {
        if f(Node::Expr(e)) {
            return true;
        }
        match &mut e.kind {
            E::Some(a) | E::IsNone(a) | E::Field(a, _) | E::TupleField(a, _) | E::EnumTag(a) | E::EnumField(a, ..) => expr(a, f),
            E::Unwrap { expr: a, .. } => expr(a, f),
            E::Binary(_, a, b) => expr(a, f) || expr(b, f),
            E::Index { list, index, .. } => expr(list, f) || expr(index, f),
            E::Cond(a, b, c) => expr(a, f) || expr(b, f) || expr(c, f),
            E::Block(b, v) => block(b, f) || expr(v, f),
            E::CallClosure(c, args) => expr(c, f) || args.iter_mut().any(|a| expr(a, f)),
            E::Call(_, args) | E::Builtin(_, args) | E::StructLit(_, args) | E::EnumLit(_, _, args) | E::TupleLit(args)
            | E::ListLit(args) => args.iter_mut().any(|a| expr(a, f)),
            _ => false,
        }
    }

    /// The nth simplification of the program; None when there are no more.
    fn step(p: &Program, n: usize) -> Option<Program> {
        let mut p = p.clone();
        let mut left = n;
        let count = |k: usize, left: &mut usize| if *left < k { Some(*left) } else { *left -= k; None };
        for f in &mut p.funcs {
            let done = block(&mut f.body, &mut |node| match node {
                Node::Block(b) => match count(b.len(), &mut left) {
                    Some(i) => {
                        b.remove(i);
                        true
                    }
                    None => false,
                },
                Node::Expr(e) => {
                    let mut parts = vec![];
                    crate::analysis::children(e, &mut |c| {
                        if c.ty == e.ty {
                            parts.push(c.clone());
                        }
                    });
                    match count(parts.len(), &mut left) {
                        Some(i) => {
                            *e = parts.swap_remove(i);
                            true
                        }
                        None => false,
                    }
                }
            });
            if done {
                return Some(p);
            }
        }
        None
    }

    pub fn fails(p: &Prog) -> bool {
        let want = std::panic::catch_unwind(|| {
            let mut m = Machine { p: &p.p, out: String::new() };
            m.call(p.p.main, vec![], &[]);
            m.out
        });
        let ran = p.ran("");
        want.is_ok_and(|want| ran.out != want && !ran.err.contains("end of function"))
    }

    pub fn run(mut p: Prog) -> Prog {
        std::panic::set_hook(Box::new(|_| {}));
        let mut n = 0;
        while let Some(next) = step(&p.p, n) {
            let next = p.with(next);
            if fails(&next) {
                p = next;
            } else {
                n += 1;
            }
        }
        let _ = std::panic::take_hook();
        p
    }
}

#[test]
fn random_struct_programs() {
    let rounds: u64 = std::env::var("WEAR_JS_ROUNDS").ok().and_then(|r| r.parse().ok()).unwrap_or(60);
    let first: u64 = std::env::var("WEAR_JS_SEED").ok().and_then(|r| r.parse().ok()).unwrap_or(1);
    // Many programs in one process, because starting Node.js takes much longer than running them.
    for start in (first..first + rounds).step_by(30) {
        let mut wants = vec![];
        let mut files = vec![];
        let mut code = String::from("const say = [];\nglobalThis.__wear_write = (fd, t) => say.push(t);\nconst out = [];\n");
        for seed in start..(start + 30).min(first + rounds) {
            let p = program(seed);
            let mut m = Machine { p: &p.p, out: String::new() };
            m.call(p.p.main, vec![], &[]);
            wants.push((seed, m.out));
            let path = std::env::temp_dir().join(format!("wear-js-{}-s{seed}.mjs", std::process::id()));
            std::fs::write(&path, p.compile(false).code).unwrap();
            code.push_str(&format!("await import({:?}); out.push(say.join('')); say.length = 0;\n", url(&path)));
            files.push(path);
        }
        code.push_str("process.stdout.write(out.join('\\0'));\n");
        let ran = node(&code);
        for (got, (seed, want)) in ran.out.split('\0').zip(&wants) {
            if got != want {
                let mut p = program(*seed);
                if shrink::fails(&p) {
                    p = shrink::run(p);
                }
                let mut m = Machine { p: &p.p, out: String::new() };
                m.call(p.p.main, vec![], &[]);
                let code = p.compile(false).code;
                let start = code.find("class P").unwrap_or(0);
                if std::env::var_os("WEAR_JS_IR").is_some() {
                    p.p.funcs.iter().for_each(|f| eprintln!("IR {} {:?} {:?}", f.name, f.locals, f.body));
                }
                panic!("seed {seed}\n{}\n--- got\n{}\n--- want\n{}{}", &code[start..], p.ran("").out, m.out, ran.err);
            }
        }
        assert_eq!((ran.err.as_str(), ran.code), ("", 0));
        files.iter().for_each(|f| drop(std::fs::remove_file(f)));
    }
}
