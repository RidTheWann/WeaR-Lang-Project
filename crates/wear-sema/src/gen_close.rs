//! Ends generators that a `for` leaves early, on targets whose objects do not notice that nobody
//! refers to them any more.
//!
//! `for r in rows(name): break` runs the `finally` blocks of `rows`. Where the compiler knows the
//! function, `generators::Consume` sees to that. Here are the others: a call of a closure or of a
//! method, whose result may come from any generator function of that type. The loop closes it only
//! if it can be the only one that has it, which is so when nothing on the way returns a variable
//! or a field. A parameter counts as well if every call gives it such a generator and the function
//! mentions it only in the loop: `any(ready(x) for x in rows())`.

use crate::gen_use::Consumer;
use crate::lower::{ex, st};
use crate::walk::{walk_expr, walk_stmt, Visit};
use std::collections::BTreeMap;
use wear_syntax::map::HashSet;
use wear_ir::walk::{each_expr, each_stmt, Node};
use wear_ir::*;
use wear_syntax::source::Span;

pub struct Closers {
    /// The function that closes an `iter[T]`, for every such type.
    pub closers: BTreeMap<TypeId, FuncId>,
    /// Loops that have a `try` already.
    done: HashSet<(usize, LocalId)>,
}

impl Closers {
    pub fn new() -> Self {
        Closers { closers: BTreeMap::new(), done: HashSet::default() }
    }

    /// Puts loops over generators of these types into a `try` that closes them. True if there were
    /// any, so that more generators have something to do at their end.
    pub fn guard(&mut self, p: &mut Program, gens: &HashSet<FuncId>, steps: &HashSet<FuncId>, types: &HashSet<TypeId>, uses: &[Vec<Consumer>]) -> bool {
        let fresh = Fresh::new(p, gens, steps);
        let mut loops: Vec<(usize, LocalId)> = vec![];
        for i in 0..p.funcs.len() {
            let mut find = Find { p, fresh: &fresh, found: vec![], at: i };
            each_stmt(Node::Block(&p.funcs[i].body), &mut |s| find.stmt(s, types));
            let known = |l: &LocalId| uses[i].iter().any(|c| c.var == *l) || self.done.contains(&(i, *l));
            loops.extend(find.found.into_iter().filter(|l| !known(l)).map(|l| (i, l)));
        }
        let mut any = false;
        for i in 0..p.funcs.len() {
            for n in stepped(&p.funcs[i], steps) {
                let l = p.funcs[i].params[n];
                let ty = p.funcs[i].locals[l.0 as usize].ty;
                if types.contains(&ty) && fresh.params.contains(&(i, l)) && self.done.insert((i, l)) {
                    let close = self.closer(p, ty);
                    let f = &mut p.funcs[i];
                    let body = std::mem::take(&mut f.body);
                    f.body.push(closed_after(body, l, ty, close, f.span));
                    any = true;
                }
            }
        }
        for (i, l) in loops {
            let ty = p.funcs[i].locals[l.0 as usize].ty;
            let close = self.closer(p, ty);
            let mut body = std::mem::take(&mut p.funcs[i].body);
            let mut wrap = Wrap { var: l, ty, close, tail: None, done: false };
            wrap.block(&mut body);
            p.funcs[i].body = body;
            self.done.insert((i, l));
            any |= wrap.done;
        }
        any
    }

    fn closer(&mut self, p: &mut Program, ty: TypeId) -> FuncId {
        *self.closers.entry(ty).or_insert_with(|| {
            let it = Local { name: "it".into(), ty, boxed: false, mutated: false, hidden: false };
            p.funcs.push(Func {
                name: "close generator".into(),
                symbol: String::new(),
                params: vec![LocalId(0)],
                captures: vec![],
                ret: TypeTable::UNIT,
                locals: vec![it],
                body: vec![],
                raises: false,
                self_inout: false,
                is_closure: false,
                origin: None,
                called: None,
                called_as: None,
                defaults: vec![],
                export: None,
                span: Span::default(),
            });
            FuncId(p.funcs.len() as u32 - 1)
        })
    }
}

/// Body of a closer: `close` of the class that the generator has. `all` has the classes and their
/// functions.
pub fn choose(ty: TypeId, all: &[(TypeId, FuncId)], types: &TypeTable) -> Block {
    let span = Span::default();
    let it = || Box::new(ex(ExprKind::Local(LocalId(0)), ty, span));
    let mut out = vec![];
    for (class, close) in all {
        let Type::Class(c) = *types.get(*class) else { continue };
        let test = ex(ExprKind::IsInstance(it(), c), TypeTable::BOOL, span);
        let own = ex(ExprKind::Downcast(it()), *class, span);
        let call = ex(ExprKind::Call(*close, vec![own]), TypeTable::UNIT, span);
        out.push(st(StmtKind::If(test, vec![st(StmtKind::Expr(call), span)], vec![]), span));
    }
    out
}

struct Find<'p> {
    p: &'p Program,
    fresh: &'p Fresh,
    found: Vec<LocalId>,
    at: usize,
}

impl Find<'_> {
    fn stmt(&mut self, s: &Stmt, types: &HashSet<TypeId>) {
        let StmtKind::Let(l, Some(v)) = &s.kind else { return };
        let info = &self.p.funcs[self.at].locals[l.0 as usize];
        if info.hidden && !info.boxed && types.contains(&info.ty) && self.fresh.expr(self.at, v) {
            self.found.push(*l);
        }
    }
}

/// Functions whose result nobody else has.
struct Fresh {
    funcs: Vec<bool>,
    slots: Vec<bool>,
    /// Types of which some function value returns something that others may have.
    kept: HashSet<TypeId>,
    /// Parameters whose argument is always fresh and that only one place uses.
    params: HashSet<(usize, LocalId)>,
    senders: Senders,
}

/// Generators that can get values are objects with the steps inside, see `sends.rs`.
struct Senders {
    /// Types of these objects.
    types: HashSet<TypeId>,
    mails: HashSet<TypeId>,
    /// Functions that give the steps of such an object.
    steps: HashSet<FuncId>,
}

impl Senders {
    fn new(p: &Program) -> Self {
        let named = |start: &str| {
            let is = |t: &TypeId| matches!(p.types.get(*t), Type::Class(c) if p.classes[c.0 as usize].name.starts_with(start));
            p.funcs.iter().flat_map(|f| f.params.iter().map(|l| f.locals[l.0 as usize].ty)).filter(is).collect::<HashSet<TypeId>>()
        };
        let types = named("__Sending[");
        let hands = |f: &Func| f.name.starts_with("__steps_of(") && f.params.len() == 1 && types.contains(&f.locals[f.params[0].0 as usize].ty);
        let steps = (0..p.funcs.len()).filter(|i| hands(&p.funcs[*i])).map(|i| FuncId(i as u32)).collect();
        Senders { mails: named("__Mail["), steps, types }
    }

    /// `__Sending(steps, mail, false)`: the object is made here.
    fn makes(&self, e: &Expr, args: &[Expr]) -> bool {
        self.types.contains(&e.ty) && args.get(1).is_some_and(|m| self.mails.contains(&m.ty))
    }
}

/// Positions of the parameters that are nothing but asked for the next element: the function itself is
/// the loop, as in `(f(x) for x in rows())`.
fn stepped(f: &Func, steps: &HashSet<FuncId>) -> Vec<usize> {
    let mut asked = vec![0; f.params.len()];
    let mut all = vec![0; f.params.len()];
    let at = |l: &LocalId| f.params.iter().position(|p| p == l);
    each_expr(Node::Block(&f.body), &mut |e| match &e.kind {
        ExprKind::Local(l) => at(l).into_iter().for_each(|n| all[n] += 1),
        ExprKind::Closure { captures, .. } => captures.iter().filter_map(at).for_each(|n| all[n] += 1),
        ExprKind::Call(g, args) if steps.contains(g) => {
            if let Some(Expr { kind: ExprKind::Local(l), .. }) = args.first() {
                at(l).into_iter().for_each(|n| asked[n] += 1);
            }
        }
        _ => {}
    });
    (0..all.len()).filter(|n| all[*n] > 0 && all[*n] == asked[*n]).collect()
}

/// Parameters with a generator that are mentioned once or only asked for elements, in functions that
/// are only called by name.
fn single_use(p: &Program, values: &[usize], steps: &HashSet<FuncId>) -> HashSet<(usize, LocalId)> {
    let methods: HashSet<usize> = p.classes.iter().flat_map(|c| &c.vtable).flatten().map(|f| f.0 as usize).collect();
    let mut out = HashSet::default();
    for (i, f) in p.funcs.iter().enumerate() {
        if f.is_closure || f.export.is_some() || values.contains(&i) || methods.contains(&i) {
            continue;
        }
        let mut count = vec![0; f.params.len()];
        let mut mention = |l: &LocalId| {
            if let Some(n) = f.params.iter().position(|p| p == l) {
                count[n] += 1;
            }
        };
        each_expr(Node::Block(&f.body), &mut |e| match &e.kind {
            ExprKind::Local(l) => mention(l),
            ExprKind::Closure { captures, .. } => captures.iter().for_each(|l| (0..2).for_each(|_| mention(l))),
            _ => {}
        });
        for l in stepped(f, steps) {
            count[l] = 1;
        }
        let is_iter = |l: &LocalId| matches!(p.types.get(f.locals[l.0 as usize].ty), Type::Class(_));
        out.extend(f.params.iter().zip(&count).filter(|(l, n)| **n == 1 && is_iter(l)).map(|(l, _)| (i, *l)));
    }
    out
}

impl Fresh {
    fn new(p: &Program, gens: &HashSet<FuncId>, steps: &HashSet<FuncId>) -> Self {
        let n = p.funcs.len();
        let mut values: Vec<usize> = vec![];
        for g in &p.funcs {
            each_expr(Node::Block(&g.body), &mut |e| {
                if let ExprKind::FuncRef(h) | ExprKind::Closure { func: h, .. } = &e.kind {
                    values.push(h.0 as usize);
                }
            });
        }
        let params = single_use(p, &values, steps);
        let mut f = Fresh { funcs: vec![true; n], slots: vec![true; p.slots.len()], kept: HashSet::default(), params, senders: Senders::new(p) };
        loop {
            let mut change = false;
            for (i, g) in p.funcs.iter().enumerate() {
                let mut kept = vec![];
                each_expr(Node::Block(&g.body), &mut |e| {
                    let ExprKind::Call(h, args) = &e.kind else { return };
                    let params = &p.funcs[h.0 as usize].params;
                    for (a, l) in args.iter().zip(params) {
                        if f.params.contains(&(h.0 as usize, *l)) && !f.expr(i, a) {
                            kept.push((h.0 as usize, *l));
                        }
                    }
                });
                change |= !kept.is_empty();
                kept.iter().for_each(|k| {
                    f.params.remove(k);
                });
            }
            for i in 0..n {
                if !f.funcs[i] || gens.contains(&FuncId(i as u32)) {
                    continue;
                }
                let mut ok = true;
                each_stmt(Node::Block(&p.funcs[i].body), &mut |s| {
                    if let StmtKind::Return(Some(v)) = &s.kind {
                        ok &= f.expr(i, v);
                    }
                });
                if !ok {
                    f.funcs[i] = false;
                    change = true;
                }
            }
            for c in &p.classes {
                for (s, m) in c.vtable.iter().enumerate() {
                    if f.slots[s] && m.is_some_and(|m| !f.funcs[m.0 as usize]) {
                        f.slots[s] = false;
                        change = true;
                    }
                }
            }
            for v in &values {
                if !f.funcs[*v] {
                    change |= f.kept.insert(p.funcs[*v].ret);
                }
            }
            if !change {
                return f;
            }
        }
    }

    /// The value of `e`, which stands in the function with number `at`.
    fn expr(&self, at: usize, e: &Expr) -> bool {
        match &e.kind {
            ExprKind::Local(l) => self.params.contains(&(at, *l)),
            ExprKind::Call(f, args) if self.senders.steps.contains(f) => self.expr(at, &args[0]),
            ExprKind::Call(_, args) if self.senders.makes(e, args) => true,
            ExprKind::Call(f, _) => self.funcs[f.0 as usize],
            ExprKind::CallVirtual(s, _) => self.slots[s.0 as usize],
            ExprKind::CallClosure(..) => !self.kept.contains(&e.ty),
            ExprKind::Cond(_, a, b) => self.expr(at, a) && self.expr(at, b),
            ExprKind::Upcast(a) | ExprKind::Downcast(a) | ExprKind::Block(_, a) => self.expr(at, a),
            _ => false,
        }
    }
}

fn closed_after(body: Block, var: LocalId, ty: TypeId, close: FuncId, span: Span) -> Stmt {
    let it = ex(ExprKind::Local(var), ty, span);
    let call = ex(ExprKind::Call(close, vec![it]), TypeTable::UNIT, span);
    st(StmtKind::Try { body, catches: vec![], finally: Some(vec![st(StmtKind::Expr(call), span)]) }, span)
}

/// Puts what follows the declaration of `var` into a `try`.
struct Wrap {
    var: LocalId,
    ty: TypeId,
    close: FuncId,
    /// Variables that the value behind this block uses.
    tail: Option<HashSet<LocalId>>,
    done: bool,
}

impl Visit for Wrap {
    fn expr(&mut self, e: &mut Expr) {
        if let ExprKind::Block(ss, v) = &mut e.kind {
            let mut used = Used::default();
            used.expr(v);
            self.tail = Some(used.0);
            self.block(ss);
            return self.expr(v);
        }
        walk_expr(self, e);
    }

    fn block(&mut self, b: &mut Block) {
        let tail = self.tail.take();
        b.iter_mut().for_each(|s| self.stmt(s));
        let Some(i) = b.iter().position(|s| matches!(s.kind, StmtKind::Let(l, _) if l == self.var)) else { return };
        let needed = |s: &Stmt| matches!((&s.kind, &tail), (StmtKind::Let(l, _), Some(t)) if t.contains(l));
        if b[i + 1..].iter().any(needed) {
            return;
        }
        let span = b[i].span;
        let body = b.split_off(i + 1);
        b.push(closed_after(body, self.var, self.ty, self.close, span));
        self.done = true;
    }

    fn stmt(&mut self, s: &mut Stmt) {
        self.tail = None;
        walk_stmt(self, s);
    }
}

#[derive(Default)]
struct Used(HashSet<LocalId>);

impl Visit for Used {
    fn expr(&mut self, e: &mut Expr) {
        walk_expr(self, e);
        match &e.kind {
            ExprKind::Local(l) => {
                self.0.insert(*l);
            }
            ExprKind::Closure { captures, .. } => self.0.extend(captures),
            _ => {}
        }
    }
}
