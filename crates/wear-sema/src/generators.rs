//! Generators: functions that stop at every `yield` and go on there when they are asked for the
//! next element. Runs on the finished IR, where every type is known, and leaves nothing special
//! behind for the backends.
//!
//! Lowering writes a generator function as if `yield e` were `return e` and a plain `return` the
//! end. Here such a function becomes
//!
//! * a class derived from `iter[T]` whose fields are the parameters, the captured variables and
//!   those variables that are still needed after some `yield`; all others stay local,
//! * the function itself, which now only creates an object of that class,
//! * a step function that runs from one `yield` to the next.
//!
//! The IR has no jumps, so the step function finds its way back through the blocks around the
//! `yield` where it stopped. The local variable `at` holds the number of that `yield`, or 0 once
//! the place is reached. Statements in front of it are skipped with `if at == 0`, conditions of
//! loops and branches on the way are taken as decided:
//!
//! ```text
//! while c:                 while at != 0 or c:
//!     a                        if at == 0:
//!     yield x                      a
//!     b                            state = 1; return x
//!                              at = 0
//!                              b
//! ```
//!
//! An `async` function is the same with another class, `coroutine[T]` or `async_iter[T]`. It has
//! more fields that others look at: the result or the current element, and whether an asynchronous
//! generator has to end. Its step function tells with a `bool` whether it stopped at a `yield` (true)
//! or because something it waits for is not there yet (false). `hoist` prepares its body.

use crate::finish::natural;
use crate::gen_close::Closers;
use crate::gen_use::{self, Consumer, Renumber};
use crate::lower::{ex, st};
use crate::walk::{walk_expr, walk_stmt, Visit};
use std::collections::BTreeMap;
use wear_syntax::map::{HashMap, HashSet};
use wear_ir::verify::is_subclass;
use wear_ir::*;
use wear_syntax::source::Span;

const INT: TypeId = TypeTable::INT;
const BOOL: TypeId = TypeTable::BOOL;

/// Field 0 of `iter[T]`: the `yield` where the generator stopped, 0 at the start. While the function
/// runs and after its end it is -1; `-1 - n` asks the function to leave from `yield` n on.
const STATE: u32 = 0;
/// Field 2 of `async_iter[T]`: the generator is asked to end.
const CLOSING: u32 = 2;

/// What lowering found.
pub struct Generators {
    /// All functions with `yield` or `async`.
    pub all: Vec<FuncId>,
    /// The functions that lowering calls for the next step, one for every `iter[T]`, `coroutine[T]` and
    /// `async_iter[T]`; they become virtual methods.
    pub steppers: Vec<(ClassId, FuncId)>,
    /// The functions with `async`, with the variable that stands for the object made of them.
    pub coroutines: HashMap<FuncId, LocalId>,
}

/// What the other passes and functions need to know about a generator function.
struct Info {
    class: TypeId,
    step: FuncId,
    /// Lets the function leave from where it stopped, if it has `finally` blocks to run.
    close: Option<FuncId>,
    /// For generators that never leave the function that creates them.
    value: Option<Value>,
}

/// The state as a struct instead of an object.
struct Value {
    id: StructId,
    ty: TypeId,
    step: FuncId,
    close: Option<FuncId>,
    /// What the fields are at the start.
    start: Vec<Start>,
}

#[derive(Clone)]
enum Start {
    /// The parameter with this number.
    Input(usize),
    Value(Expr),
}

struct Expand<'p> {
    p: &'p mut Program,
    slots: HashMap<ClassId, SlotId>,
    infos: HashMap<FuncId, Info>,
    /// Functions that are taken apart already, or just now.
    begun: HashSet<FuncId>,
    /// Per function: variables with generators that stay there.
    uses: Vec<Vec<Consumer>>,
    /// Some function uses this generator in that way.
    local: HashSet<FuncId>,
    coroutines: HashMap<FuncId, LocalId>,
    coroutine_types: HashSet<TypeId>,
}

/// Takes all generator and `async` functions of the program apart.
pub fn expand(p: &mut Program, made: Generators, defaults: &mut Vec<FuncId>, js: bool) {
    let Generators { all, steppers, mut coroutines } = made;
    if steppers.is_empty() && all.is_empty() {
        return;
    }
    let steps: HashSet<FuncId> = steppers.iter().map(|s| s.1).collect();
    let (asyncs, mut generators): (Vec<FuncId>, Vec<FuncId>) = all.iter().partition(|f| coroutines.contains_key(f));
    asyncs.iter().for_each(|f| crate::hoist::hoist(p, *f));
    cells(p, &all);
    gen_use::lift(p, &generators);
    gen_use::forward(p, &generators);
    gen_use::one_name(p, &steps);
    gen_use::specialise(p, &mut generators, &mut coroutines, &steps);
    let mut asyncs: Vec<FuncId> = coroutines.keys().copied().collect();
    asyncs.sort();

    let mut slots: HashMap<ClassId, SlotId> = HashMap::default();
    let mut calls: HashMap<FuncId, SlotId> = HashMap::default();
    for (class, f) in steppers {
        let slot = SlotId(p.slots.len() as u32);
        let ret = p.funcs[f.0 as usize].ret;
        p.slots.push(Slot { name: "next element".into(), class, params: vec![], ret, raises: false });
        p.classes.iter_mut().for_each(|c| c.vtable.push(None));
        defaults.push(f);
        slots.insert(class, slot);
        calls.insert(f, slot);
    }

    let all: HashSet<FuncId> = generators.iter().copied().collect();
    let mut uses: Vec<Vec<Consumer>> = p.funcs.iter_mut().map(|f| gen_use::consumers(f, &all, &steps)).collect();
    // Generators that have something to do when they are left half way.
    let mut guarded: HashSet<FuncId> = HashSet::default();
    let mut closing = Closers::new();
    loop {
        let before = guarded.len();
        for g in &generators {
            let i = g.0 as usize;
            let vars = uses[i].iter().filter(|c| guarded.contains(&c.gen)).map(|c| c.var).collect();
            if guarded_yields(&p.funcs[i].body, false, &vars) {
                guarded.insert(*g);
            }
        }
        if guarded.len() != before {
            continue;
        }
        // Everywhere else the last reference ends a generator.
        let types = guarded.iter().map(|g| p.funcs[g.0 as usize].ret).collect();
        for found in &mut uses {
            // The statements behind it go into a `try`.
            found.retain(|c| !(c.in_expr && guarded.contains(&c.gen)));
        }
        if !js || !closing.guard(p, &all, &steps, &types, &uses) {
            break;
        }
    }
    uses.resize_with(p.funcs.len(), Vec::new);
    let local = uses.iter().flatten().map(|c| c.gen).collect();
    let coroutine_types = asyncs.iter().map(|f| p.funcs[f.0 as usize].ret).collect();
    let mut x = Expand { p, slots, infos: HashMap::default(), begun: HashSet::default(), uses, local, coroutines, coroutine_types };
    for g in generators.iter().chain(&asyncs) {
        x.declare(*g, guarded.contains(g));
    }
    for g in generators.iter().chain(&asyncs) {
        x.generator(*g);
    }
    for f in (0..x.uses.len() as u32).map(FuncId).filter(|f| !all.contains(f) && !asyncs.contains(f)) {
        x.consume(f);
    }
    let mut closed: Vec<(TypeId, TypeId, FuncId)> = vec![];
    for g in &generators {
        let Some(info) = x.infos.get(g) else { continue };
        let Type::Class(c) = *x.p.types.get(info.class) else { continue };
        let base = x.p.classes[c.0 as usize].base.map(|b| x.p.types.intern(Type::Class(b)));
        closed.extend(base.zip(info.close).map(|(b, close)| (b, info.class, close)));
    }
    for (ty, f) in closing.closers {
        let all: Vec<_> = closed.iter().filter(|c| c.0 == ty).map(|c| (c.1, c.2)).collect();
        p.funcs[f.0 as usize].body = crate::gen_close::choose(ty, &all, &p.types);
    }
    gen_use::all_bodies(p, &mut Virtual { calls });
}

/// Some `yield` of the block can be left with a `finally` block to run. `risky` are variables with
/// generators for which that is so as well.
fn guarded_yields(b: &Block, mut inside: bool, risky: &HashSet<LocalId>) -> bool {
    b.iter().any(|s| match &s.kind {
        StmtKind::Return(Some(_)) => inside,
        StmtKind::Let(l, _) => {
            inside |= risky.contains(l);
            false
        }
        StmtKind::If(_, a, b) => guarded_yields(a, inside, risky) || guarded_yields(b, inside, risky),
        StmtKind::Loop { body, .. } | StmtKind::ForRange { body, .. } => guarded_yields(body, inside, risky),
        StmtKind::Block(b) => guarded_yields(b, inside, risky),
        StmtKind::Try { body, catches, finally } => {
            let inside = inside || finally.is_some();
            guarded_yields(body, inside, risky) || catches.iter().any(|c| guarded_yields(&c.body, inside, risky))
        }
        _ => false,
    })
}

struct Virtual {
    calls: HashMap<FuncId, SlotId>,
}

impl Visit for Virtual {
    fn expr(&mut self, e: &mut Expr) {
        walk_expr(self, e);
        if let ExprKind::Call(f, args) = &mut e.kind {
            if let Some(s) = self.calls.get(f) {
                e.kind = ExprKind::CallVirtual(*s, std::mem::take(args));
            }
        }
    }
}

// ------------------------------------------------------------- shared variables

/// A variable that a generator shares with closures becomes an object with one field, because the
/// cells of the backends cannot be kept in the fields of the generator.
fn cells(p: &mut Program, generators: &[FuncId]) {
    // Variables of different functions that are the same one: closures and what they capture.
    struct Links {
        at: u32,
        found: Vec<((u32, u32), (u32, u32))>,
        captures: Vec<Vec<LocalId>>,
    }
    impl Visit for Links {
        fn expr(&mut self, e: &mut Expr) {
            walk_expr(self, e);
            if let ExprKind::Closure { func, captures } = &e.kind {
                for (outer, inner) in captures.iter().zip(&self.captures[func.0 as usize]) {
                    self.found.push(((self.at, outer.0), (func.0, inner.0)));
                }
            }
        }
    }
    let mut todo: Vec<(u32, u32)> = vec![];
    for f in generators {
        let g = &p.funcs[f.0 as usize];
        todo.extend((0..g.locals.len()).filter(|i| g.locals[*i].boxed).map(|i| (f.0, i as u32)));
    }
    if todo.is_empty() {
        return;
    }
    let mut links = Links { at: 0, found: vec![], captures: p.funcs.iter().map(|f| f.captures.clone()).collect() };
    for i in 0..p.funcs.len() {
        links.at = i as u32;
        links.block(&mut p.funcs[i].body);
    }
    let mut next: HashMap<(u32, u32), Vec<(u32, u32)>> = HashMap::default();
    for (a, b) in links.found {
        if p.funcs[a.0 as usize].locals[a.1 as usize].boxed {
            next.entry(a).or_default().push(b);
            next.entry(b).or_default().push(a);
        }
    }
    let mut found: BTreeMap<u32, Vec<(LocalId, TypeId)>> = BTreeMap::new();
    let mut classes: HashMap<TypeId, ClassId> = HashMap::default();
    let mut seen: HashSet<(u32, u32)> = HashSet::default();
    while let Some(v) = todo.pop() {
        if !seen.insert(v) {
            continue;
        }
        todo.extend(next.get(&v).into_iter().flatten());
        let ty = p.funcs[v.0 as usize].locals[v.1 as usize].ty;
        let class = *classes.entry(ty).or_insert_with(|| {
            let id = ClassId(p.classes.len() as u32);
            let fields = vec![Field { name: "value".into(), ty }];
            let vtable = vec![None; p.slots.len()];
            p.classes.push(Class { name: "shared variable".into(), symbol: String::new(), base: None, fields, vtable, del: None });
            id
        });
        let cell = p.types.intern(Type::Class(class));
        found.entry(v.0).or_default().push((LocalId(v.1), cell));
    }
    for (f, mut vars) in found {
        vars.sort();
        let g = &mut p.funcs[f as usize];
        let mut body = std::mem::take(&mut g.body);
        let mut fixed = Fixed(HashSet::default());
        fixed.block(&mut body);
        let mut c = Cells { cells: HashMap::default(), types: &p.types, locals: &mut g.locals };
        let mut start = vec![];
        for (l, cell) in vars {
            let ty = c.locals[l.0 as usize].ty;
            let given = g.params.contains(&l);
            if given || fixed.0.contains(&l) {
                // The variable itself keeps its type; the cell is made from its value.
                let to = c.new(&c.locals[l.0 as usize].name.clone(), cell);
                c.locals[l.0 as usize].boxed = false;
                c.cells.insert(l, (to, cell));
                if given {
                    let v = c.make(cell, Some(local(l, ty, g.span)), g.span);
                    start.push(st(StmtKind::Let(to, Some(v)), g.span));
                }
            } else {
                let info = &mut c.locals[l.0 as usize];
                (info.ty, info.boxed) = (cell, false);
                c.cells.insert(l, (l, cell));
            }
        }
        c.block(&mut body);
        start.append(&mut body);
        g.body = start;
    }
}

/// Variables that get their value from a statement other than `Let`.
struct Fixed(HashSet<LocalId>);

impl Visit for Fixed {
    fn stmt(&mut self, s: &mut Stmt) {
        walk_stmt(self, s);
        match &s.kind {
            StmtKind::ForRange { var, .. } => {
                self.0.insert(*var);
            }
            StmtKind::Try { catches, .. } => self.0.extend(catches.iter().filter_map(|c| c.var)),
            _ => {}
        }
    }
}

struct Cells<'a> {
    /// Per shared variable: the variable with the cell and its type.
    cells: HashMap<LocalId, (LocalId, TypeId)>,
    types: &'a TypeTable,
    locals: &'a mut Vec<Local>,
}

impl Cells<'_> {
    fn new(&mut self, name: &str, ty: TypeId) -> LocalId {
        self.locals.push(Local { name: name.into(), ty, boxed: false, mutated: false, hidden: false });
        LocalId(self.locals.len() as u32 - 1)
    }

    /// A new cell with the value.
    fn make(&mut self, cell: TypeId, v: Option<Expr>, span: Span) -> Expr {
        let Type::Class(c) = *self.types.get(cell) else { unreachable!("a cell is a class") };
        let new = ex(ExprKind::New(c), cell, span);
        let Some(v) = v else { return new };
        let ty = v.ty;
        let value = self.new("value", ty);
        let l = self.new("cell", cell);
        let this = local(l, cell, span);
        let place = ex(ExprKind::Field(Box::new(this.clone()), 0), ty, span);
        let ss = vec![
            st(StmtKind::Let(value, Some(v)), span),
            st(StmtKind::Let(l, Some(new)), span),
            st(StmtKind::Assign(place, local(value, ty, span)), span),
        ];
        ex(ExprKind::Block(ss, Box::new(this)), cell, span)
    }

    /// The cell of a variable that some other statement sets.
    fn copy(&mut self, var: LocalId, body: &mut Block, span: Span) {
        if let Some((to, cell)) = self.cells.get(&var).copied().filter(|c| c.0 != var) {
            let ty = self.locals[var.0 as usize].ty;
            let v = self.make(cell, Some(local(var, ty, span)), span);
            body.insert(0, st(StmtKind::Let(to, Some(v)), span));
        }
    }
}

impl Visit for Cells<'_> {
    fn expr(&mut self, e: &mut Expr) {
        walk_expr(self, e);
        match &mut e.kind {
            ExprKind::Local(l) => {
                if let Some((to, cell)) = self.cells.get(l).copied() {
                    e.kind = ExprKind::Field(Box::new(local(to, cell, e.span)), 0);
                }
            }
            ExprKind::Closure { captures, .. } => {
                captures.iter_mut().for_each(|l| *l = self.cells.get(l).map_or(*l, |c| c.0));
            }
            _ => {}
        }
    }

    fn stmt(&mut self, s: &mut Stmt) {
        walk_stmt(self, s);
        let span = s.span;
        match &mut s.kind {
            StmtKind::Let(l, v) => {
                if let Some((_, cell)) = self.cells.get(l).copied() {
                    *v = Some(self.make(cell, v.take(), span));
                }
            }
            StmtKind::ForRange { var, body, .. } => self.copy(*var, body, span),
            StmtKind::Try { catches, .. } => {
                for c in catches {
                    if let Some(v) = c.var {
                        self.copy(v, &mut c.body, span);
                    }
                }
            }
            _ => {}
        }
    }
}

// ---------------------------------------------------------------- live variables

#[derive(Clone, Default, PartialEq)]
struct Set(Vec<u64>);

impl Set {
    fn new(n: usize) -> Set {
        Set(vec![0; n.div_ceil(64)])
    }
    fn add(&mut self, l: LocalId) {
        self.0[l.0 as usize / 64] |= 1 << (l.0 % 64);
    }
    fn remove(&mut self, l: LocalId) {
        self.0[l.0 as usize / 64] &= !(1 << (l.0 % 64));
    }
    fn has(&self, l: LocalId) -> bool {
        self.0[l.0 as usize / 64] >> (l.0 % 64) & 1 == 1
    }
    fn join(&mut self, o: &Set) {
        self.0.iter_mut().zip(&o.0).for_each(|(a, b)| *a |= b);
    }
    fn or(mut self, o: &Set) -> Set {
        self.join(o);
        self
    }
}

/// Which variables may be read later, from the end of the function to its start.
struct Live {
    /// Live after some `yield`.
    across: Set,
    /// Per enclosing loop: what is live where `break` and `continue` lead.
    loops: Vec<(Set, Set)>,
    /// What handlers and `finally` blocks around the current statement need.
    after_error: Set,
}

impl Live {
    fn block(&mut self, b: &Block, mut out: Set) -> Set {
        for s in b.iter().rev() {
            out = self.stmt(s, out);
            out.join(&self.after_error);
        }
        out
    }

    fn stmt(&mut self, s: &Stmt, mut out: Set) -> Set {
        match &s.kind {
            StmtKind::Let(l, v) => {
                out.remove(*l);
                match v {
                    Some(v) => self.expr(v, out),
                    None => out,
                }
            }
            StmtKind::Assign(p, v) => {
                if let ExprKind::Local(l) = p.kind {
                    out.remove(l);
                    return self.expr(v, out);
                }
                let out = self.expr(v, out);
                self.expr(p, out)
            }
            StmtKind::OpAssign(p, _, v) | StmtKind::StrAppend(p, v) => {
                let out = self.expr(v, out);
                self.expr(p, out)
            }
            StmtKind::Expr(e) => self.expr(e, out),
            StmtKind::If(c, a, b) => {
                let x = self.block(a, out.clone());
                let y = self.block(b, out);
                self.expr(c, x.or(&y))
            }
            StmtKind::Loop { cond, body, step } => {
                let mut head = Set::new(self.across.0.len() * 64);
                loop {
                    let step = self.block(step, head.clone());
                    self.loops.push((out.clone(), step.clone()));
                    let inside = self.block(body, step);
                    self.loops.pop();
                    let new = self.expr(cond, inside.or(&out)).or(&head);
                    if new == head {
                        return head;
                    }
                    head = new;
                }
            }
            StmtKind::ForRange { var, start, end, body, .. } => {
                let mut head = out.clone();
                loop {
                    self.loops.push((out.clone(), head.clone()));
                    let mut inside = self.block(body, head.clone());
                    self.loops.pop();
                    inside.remove(*var);
                    let new = inside.or(&head);
                    if new == head {
                        break;
                    }
                    head = new;
                }
                let head = self.expr(end, head);
                self.expr(start, head)
            }
            StmtKind::Break | StmtKind::Continue => {
                let Some((after, step)) = self.loops.last() else { return out };
                if matches!(s.kind, StmtKind::Break) { after.clone() } else { step.clone() }
            }
            // `yield e`
            StmtKind::Return(Some(e)) => {
                self.across.join(&out);
                self.across.join(&self.after_error);
                self.expr(e, out)
            }
            StmtKind::Return(None) => self.after_error.clone(),
            StmtKind::Raise(e) => {
                let out = self.after_error.clone();
                self.expr(e, out)
            }
            StmtKind::Try { body, catches, finally } => {
                let outer = self.after_error.clone();
                let mut out = out;
                if let Some(f) = finally {
                    // It may continue behind the statement or leave it for any other place.
                    for (a, b) in &self.loops {
                        out.join(a);
                        out.join(b);
                    }
                    out.join(&outer);
                    out = self.block(f, out);
                    self.after_error.join(&out);
                }
                let mut handlers = self.after_error.clone();
                for c in catches {
                    let mut x = self.block(&c.body, out.clone());
                    if let Some(v) = c.var {
                        x.remove(v);
                    }
                    handlers.join(&x);
                }
                self.after_error.join(&handlers);
                let x = self.block(body, out).or(&handlers);
                self.after_error = outer;
                x
            }
            StmtKind::Print { parts, .. } => parts.iter().rev().fold(out, |o, e| self.expr(e, o)),
            StmtKind::Block(b) => self.block(b, out),
        }
    }

    fn all(&mut self, es: &[Expr], out: Set) -> Set {
        es.iter().rev().fold(out, |o, e| self.expr(e, o))
    }

    fn expr(&mut self, e: &Expr, mut out: Set) -> Set {
        use ExprKind::*;
        match &e.kind {
            Int(_) | Float(_) | Bool(_) | Str(_) | None | Global(_) | FuncRef(_) | CurrentClosure | New(_) => out,
            Local(l) => {
                out.add(*l);
                out
            }
            Closure { captures, .. } => {
                captures.iter().for_each(|l| out.add(*l));
                out
            }
            Some(a)
            | Unary(_, a)
            | Cast(a)
            | Upcast(a)
            | Downcast(a)
            | IsInstance(a, _)
            | IsNone(a)
            | Unwrap { expr: a, .. }
            | Field(a, _)
            | TupleField(a, _)
            | EnumTag(a)
            | EnumField(a, _, _) => self.expr(a, out),
            Binary(_, a, b) | Index { list: a, index: b, .. } | DictIndex(a, b) => {
                let out = self.expr(b, out);
                self.expr(a, out)
            }
            And(a, b) | Or(a, b) => {
                let more = self.expr(b, out.clone());
                self.expr(a, more.or(&out))
            }
            Cond(c, a, b) => {
                let x = self.expr(a, out.clone());
                let y = self.expr(b, out);
                self.expr(c, x.or(&y))
            }
            Block(ss, v) => {
                let out = self.expr(v, out);
                self.block(ss, out)
            }
            Call(_, xs)
            | CallVirtual(_, xs)
            | CallExtern(_, xs)
            | Builtin(_, xs)
            | StructLit(_, xs)
            | EnumLit(_, _, xs)
            | TupleLit(xs)
            | ListLit(xs)
            | SetLit(xs) => self.all(xs, out),
            CallClosure(f, xs) => {
                let out = self.all(xs, out);
                self.expr(f, out)
            }
            DictLit(kvs) => kvs.iter().rev().fold(out, |o, (k, v)| {
                let o = self.expr(v, o);
                self.expr(k, o)
            }),
        }
    }
}

// -------------------------------------------------------------- types of fields

/// `__del__` can run when a value of this type goes away.
fn has_del(p: &Program, t: TypeId, seen: &mut HashSet<TypeId>) -> bool {
    if !seen.insert(t) {
        return false;
    }
    match p.types.get(t).clone() {
        Type::List(a) | Type::Set(a) | Type::Optional(a) => has_del(p, a, seen),
        Type::Dict(a, b) => has_del(p, a, seen) || has_del(p, b, seen),
        Type::Tuple(ts) => ts.iter().any(|t| has_del(p, *t, seen)),
        Type::Struct(s) => p.structs[s.0 as usize].fields.iter().any(|f| has_del(p, f.ty, seen)),
        Type::Enum(e) => p.enums[e.0 as usize].variants.iter().flat_map(|v| &v.fields).any(|f| has_del(p, f.ty, seen)),
        Type::Class(c) => (0..p.classes.len()).any(|i| {
            let sub = &p.classes[i];
            is_subclass(p, ClassId(i as u32), c) && (sub.del.is_some() || sub.fields.iter().any(|f| has_del(p, f.ty, seen)))
        }),
        _ => false,
    }
}

/// A value that costs nothing to make, for fields that have no meaning yet.
fn cheap_zero(p: &Program, t: TypeId, span: Span) -> Option<Expr> {
    let kind = match p.types.get(t) {
        Type::Tuple(ts) => ExprKind::TupleLit(ts.iter().map(|t| cheap_zero(p, *t, span)).collect::<Option<_>>()?),
        Type::Enum(e) if p.enums[e.0 as usize].is_plain() => ExprKind::EnumLit(*e, 0, vec![]),
        Type::List(_) | Type::Dict(..) | Type::Set(_) => return None,
        _ => return natural(&p.types, t, span),
    };
    Some(ex(kind, t, span))
}

// ------------------------------------------------------------------ the generator

/// Where a variable of the generator is kept.
#[derive(Clone, Copy)]
struct Kept {
    field: u32,
    /// The field is optional because the type has no value for "nothing yet".
    wrapped: bool,
}

struct Gen<'p> {
    p: &'p mut Program,
    locals: Vec<Local>,
    kept: HashMap<LocalId, Kept>,
    /// Variables whose objects have a `__del__`: released at the end of their block.
    watched: HashSet<LocalId>,
    /// Result type of the step function.
    step: TypeId,
    /// The generator itself, the parameter of the step function.
    this: LocalId,
    this_ty: TypeId,
    /// The `yield` to go on at; 0 when running.
    at: LocalId,
    /// The generator is being closed: leave instead of going on.
    closing: LocalId,
    /// `finally` blocks must not run because the function only stops.
    pausing: LocalId,
    /// Number of the next `yield`.
    next: u32,
    /// Inside a `try` with a `finally`.
    guarded: bool,
    /// An `async` function: nothing closes it from outside.
    is_async: bool,
    /// Some `finally` block asks `pausing`.
    tells: bool,
    /// Numbers of the `yield`s inside such a `try`.
    protected: Vec<u32>,
}

fn yields(s: &Stmt) -> u32 {
    let all = |b: &Block| b.iter().map(yields).sum::<u32>();
    match &s.kind {
        StmtKind::Return(Some(_)) => 1,
        StmtKind::If(_, a, b) => all(a) + all(b),
        StmtKind::Loop { body, .. } | StmtKind::ForRange { body, .. } => all(body),
        StmtKind::Try { body, catches, .. } => all(body) + catches.iter().map(|c| all(&c.body)).sum::<u32>(),
        StmtKind::Block(b) => all(b),
        _ => 0,
    }
}

fn yields_in(b: &Block) -> u32 {
    b.iter().map(yields).sum()
}

fn int(v: i128, span: Span) -> Expr {
    ex(ExprKind::Int(v), INT, span)
}

fn local(l: LocalId, ty: TypeId, span: Span) -> Expr {
    ex(ExprKind::Local(l), ty, span)
}

fn cmp(op: BinOp, a: Expr, b: Expr) -> Expr {
    let span = a.span;
    ex(ExprKind::Binary(op, Box::new(a), Box::new(b)), BOOL, span)
}

fn and(a: Expr, b: Expr) -> Expr {
    let span = a.span;
    ex(ExprKind::And(Box::new(a), Box::new(b)), BOOL, span)
}

fn or(a: Expr, b: Expr) -> Expr {
    let span = a.span;
    ex(ExprKind::Or(Box::new(a), Box::new(b)), BOOL, span)
}

fn not(a: Expr) -> Expr {
    let span = a.span;
    ex(ExprKind::Unary(UnOp::Not, Box::new(a)), BOOL, span)
}

fn when(c: Expr, b: Block, span: Span) -> Stmt {
    st(StmtKind::If(c, b, vec![]), span)
}

/// Local variables that occur in some code, closures included.
#[derive(Default)]
struct Mentions(HashSet<LocalId>);

impl Visit for Mentions {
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

/// `var` is assigned in the block.
fn assigns(b: &mut Block, var: LocalId) -> bool {
    struct Assigns(LocalId, bool);
    impl Visit for Assigns {
        fn stmt(&mut self, s: &mut Stmt) {
            walk_stmt(self, s);
            if let StmtKind::Assign(p, _) | StmtKind::OpAssign(p, ..) = &s.kind {
                self.1 |= matches!(p.kind, ExprKind::Local(l) if l == self.0);
            }
        }
    }
    let mut v = Assigns(var, false);
    v.block(b);
    v.1
}

impl Expand<'_> {
    /// Reserves the class and the functions of a generator, so that others can refer to them.
    fn declare(&mut self, f: FuncId, guarded: bool) {
        let p = &mut *self.p;
        let g = &p.funcs[f.0 as usize];
        let (name, span) = (g.name.clone(), g.span);
        let Type::Class(base) = *p.types.get(g.ret) else { return };
        // Without a slot nobody ever asks for an element.
        let Some(slot) = self.slots.get(&base).copied() else { return };
        let id = ClassId(p.classes.len() as u32);
        let class = p.types.intern(Type::Class(id));
        let vtable = vec![None; p.slots.len()];
        let Class { fields, del, .. } = p.classes[base.0 as usize].clone();
        p.classes.push(Class { name: format!("generator {name}"), symbol: String::new(), base: Some(base), fields, vtable, del });
        let ret = p.slots[slot.0 as usize].ret;
        let step = stepper(p, &name, class, ret, false, span);
        p.classes[id.0 as usize].vtable[slot.0 as usize] = Some(step);
        let close = guarded.then(|| closer(p, step, class, ret, false, &name, span));
        p.classes[id.0 as usize].del = close.or(del);
        self.infos.insert(f, Info { class, step, close, value: None });
    }

    /// Calls the step functions of generators that stay in the function directly.
    fn consume(&mut self, f: FuncId) {
        let found = std::mem::take(&mut self.uses[f.0 as usize]);
        let mut vars: HashMap<LocalId, Use> = HashMap::default();
        for c in found {
            let Some(info) = self.infos.get(&c.gen) else { continue };
            // Objects with `__del__` inside have to go at the end of the loop, not of the function.
            let keeps = |v: &Value| self.begun.contains(&f) && has_del(self.p, v.ty, &mut HashSet::default());
            let u = match info.value.as_ref().filter(|v| !keeps(v)) {
                Some(v) => Use { ty: v.ty, step: v.step, close: v.close, start: Some((v.id, v.start.clone())) },
                None => Use { ty: info.class, step: info.step, close: info.close, start: None },
            };
            self.p.funcs[f.0 as usize].locals[c.var.0 as usize].ty = u.ty;
            vars.insert(c.var, u);
        }
        if vars.is_empty() {
            return;
        }
        let g = &mut self.p.funcs[f.0 as usize];
        let mut body = std::mem::take(&mut g.body);
        Consume { vars, locals: &mut g.locals }.block(&mut body);
        g.body = body;
    }

    /// Writes a function as a class with a step function.
    fn generator(&mut self, f: FuncId) {
        if !self.begun.insert(f) {
            return;
        }
        // Those it runs through come first, so that their state can be a part of its own.
        for c in self.uses[f.0 as usize].clone() {
            self.generator(c.gen);
        }
        self.consume(f);
        self.split(f);
    }

    fn split(&mut self, f: FuncId) {
        let p = &mut *self.p;
        let g = &mut p.funcs[f.0 as usize];
        let (name, span, iter_ty) = (g.name.clone(), g.span, g.ret);
        let inputs: Vec<LocalId> = g.params.iter().chain(&g.captures).copied().collect();
        let mut body = std::mem::take(&mut g.body);
        let mut locals = g.locals.clone();
        let Type::Class(base) = *p.types.get(iter_ty) else { return };

        // The closure itself, for local functions that call themselves.
        let me = {
            let mut m = OwnClosure { to: LocalId(locals.len() as u32), ty: None };
            m.block(&mut body);
            m.ty.map(|ty| {
                locals.push(Local { name: "this function".into(), ty, boxed: false, mutated: false, hidden: false });
                m.to
            })
        };
        counting_loops(&mut body, &mut locals);

        let n = locals.len();
        let mut live = Live { across: Set::new(n), loops: vec![], after_error: Set::new(n) };
        let start = live.block(&body, Set::new(n));
        let mut keep = live.across;
        // The object is the parameter of the step function.
        let object = self.coroutines.get(&f).copied();
        if let Some(l) = object {
            keep.remove(l);
        }
        // Whatever exists before the first element is asked for has to be kept until then.
        inputs.iter().chain(&me).filter(|l| start.has(**l)).for_each(|l| keep.add(*l));
        let mut watched = HashSet::default();
        for (i, l) in locals.iter().enumerate() {
            // What a coroutine holds is not known yet.
            if self.coroutine_types.contains(&l.ty) || has_del(p, l.ty, &mut HashSet::default()) {
                watched.insert(LocalId(i as u32));
            }
        }
        if !watched.is_empty() {
            in_scope(&body, &watched, &mut vec![], &mut keep);
        }

        // The fields. The first ones are those of `iter[T]`.
        let mut fields = p.classes[base.0 as usize].fields.clone();
        let mut first: Vec<Start> = fields.iter().map(|x| Start::Value(base_start(p, x.ty, span))).collect();
        let own_fields = first.len();
        let mut kept: HashMap<LocalId, Kept> = HashMap::default();
        let mut optional: HashMap<TypeId, TypeId> = HashMap::default();
        for (i, l) in locals.iter().enumerate() {
            let id = LocalId(i as u32);
            if !keep.has(id) {
                continue;
            }
            let input = inputs.iter().position(|l| *l == id);
            let zero = cheap_zero(p, l.ty, span);
            let direct = input.is_some()
                || me == Some(id)
                || zero.is_some()
                || matches!(p.types.get(l.ty), Type::Struct(_) | Type::Optional(_) | Type::Tuple(_));
            let ty = if direct { l.ty } else { p.types.intern(Type::Optional(l.ty)) };
            if !direct {
                optional.insert(l.ty, ty);
            }
            let none = || (!direct).then(|| ex(ExprKind::None, ty, span));
            first.extend(input.map(Start::Input).or_else(|| zero.or_else(none).map(Start::Value)));
            kept.insert(id, Kept { field: fields.len() as u32, wrapped: !direct });
            fields.push(Field { name: l.name.clone(), ty });
        }
        watched.retain(|l| kept.get(l).is_some_and(|k| k.wrapped));

        // The function creates an object. Its own variables are the parameters, the captured ones
        // and the object.
        let Some(info) = self.infos.get(&f) else {
            // Nobody ever asks for an element.
            let made = ex(ExprKind::New(base), iter_ty, span);
            p.funcs[f.0 as usize].body = vec![st(StmtKind::Return(Some(made)), span)];
            return;
        };
        let (class, step_fn) = (info.class, info.step);
        let id = class_of(p, class);
        p.classes[id.0 as usize].fields = fields.clone();
        let mut own: Vec<Local> = inputs.iter().map(|l| locals[l.0 as usize].clone()).collect();
        let place = |l: LocalId| inputs.iter().position(|x| *x == l).map(|i| LocalId(i as u32));
        let made = LocalId(own.len() as u32);
        let this = local(made, class, span);
        own.push(Local { name: "g".into(), ty: class, boxed: false, mutated: false, hidden: false });
        let field = |i: u32, ty: TypeId| ex(ExprKind::Field(Box::new(this.clone()), i), ty, span);
        let mut make = vec![st(StmtKind::Let(made, Some(ex(ExprKind::New(id), class, span))), span)];
        for (i, v) in first[..own_fields].iter().enumerate() {
            if let Start::Value(v) = v {
                make.push(st(StmtKind::Assign(field(i as u32, v.ty), v.clone()), span));
            }
        }
        for l in inputs.iter().chain(&me) {
            if let Some(k) = kept.get(l) {
                let ty = locals[l.0 as usize].ty;
                let value = place(*l).map_or(ExprKind::CurrentClosure, ExprKind::Local);
                make.push(st(StmtKind::Assign(field(k.field, ty), ex(value, ty, span)), span));
            }
        }
        make.push(st(StmtKind::Return(Some(ex(ExprKind::Upcast(Box::new(this.clone())), iter_ty, span))), span));
        let g = &mut p.funcs[f.0 as usize];
        g.captures = g.captures.iter().filter_map(|l| place(*l)).collect();
        (g.body, g.locals) = (make, own);

        // The step function.
        let step = p.funcs[step_fn.0 as usize].ret;
        let mut new = |name: &str, ty: TypeId| {
            locals.push(Local { name: name.into(), ty, boxed: false, mutated: false, hidden: false });
            LocalId(locals.len() as u32 - 1)
        };
        let this = object.unwrap_or_else(|| new("self", class));
        let at = new("at", INT);
        let closing = new("closing", BOOL);
        let pausing = new("pausing", BOOL);
        if object.is_some() {
            locals[this.0 as usize].ty = class;
            Retype { var: this, ty: class }.block(&mut body);
        }
        let mut g = Gen {
            p,
            locals,
            kept,
            watched,
            step,
            this,
            this_ty: class,
            at,
            closing,
            pausing,
            next: 1,
            guarded: false,
            is_async: object.is_some(),
            tells: false,
            protected: vec![],
        };
        let mut inside = g.block(body, &mut true);
        let Gen { locals, kept, protected, tells, .. } = g;

        let state = ex(ExprKind::Field(Box::new(local(this, class, span)), STATE), INT, span);
        let here = || local(at, INT, span);
        let end = || st(StmtKind::Return(Some(ex(ExprKind::None, step, span))), span);
        let mut out = vec![st(StmtKind::Let(at, Some(state.clone())), span), st(StmtKind::Assign(state, int(-1, span)), span)];
        // Parameters whose value is never used are ordinary variables here.
        let mut used = Mentions::default();
        used.block(&mut inside);
        for l in inputs.iter().filter(|l| used.0.contains(l) && !kept.contains_key(l)) {
            out.push(st(StmtKind::Let(*l, None), span));
        }
        // `__closing()` asks whether the generator is being closed.
        let marker = p.funcs.iter().position(|f| f.name == "__closing").map(|i| FuncId(i as u32));
        let answer = match object {
            Some(_) => ExprKind::Field(Box::new(local(this, class, span)), CLOSING),
            None if protected.is_empty() => ExprKind::Bool(false),
            None => ExprKind::Local(closing),
        };
        Closing { marker, answer }.block(&mut inside);
        if tells {
            out.push(st(StmtKind::Let(pausing, Some(ex(ExprKind::Bool(false), BOOL, span))), span));
        }
        let finished = if protected.is_empty() {
            // Leaving at a `yield` runs nothing.
            vec![end()]
        } else {
            out.push(st(StmtKind::Let(closing, Some(ex(ExprKind::Bool(false), BOOL, span))), span));
            let real = ex(ExprKind::Binary(BinOp::Sub, Box::new(int(-1, span)), Box::new(here())), INT, span);
            // The numbers in question, as ranges.
            let mut ranges: Vec<(u32, u32)> = vec![];
            for k in &protected {
                match ranges.last_mut() {
                    Some(r) if r.1 + 1 == *k => r.1 = *k,
                    _ => ranges.push((*k, *k)),
                }
            }
            let within = |(a, b): (u32, u32)| {
                and(cmp(BinOp::Ge, here(), int(a.into(), span)), cmp(BinOp::Le, here(), int(b.into(), span)))
            };
            let inside = ranges.into_iter().map(within).reduce(or).unwrap_or(ex(ExprKind::Bool(false), BOOL, span));
            vec![
                st(StmtKind::Assign(here(), real), span),
                when(not(inside), vec![end()], span),
                st(StmtKind::Assign(local(closing, BOOL, span), ex(ExprKind::Bool(true), BOOL, span)), span),
            ]
        };
        out.push(when(cmp(BinOp::Lt, here(), int(0, span)), finished, span));
        out.append(&mut inside);
        out.push(end());
        let mut names = Fields { kept: &kept, locals, this, this_ty: class, step, optional };
        names.block(&mut out);
        let mut locals = names.locals;
        // The parameter comes first.
        let me_local = locals.remove(this.0 as usize);
        locals.insert(0, me_local);
        let to = |i: u32| LocalId(if i == this.0 { 0 } else { i + u32::from(i < this.0) });
        Renumber((0..locals.len() as u32).map(to).collect()).block(&mut out);

        // The same for a state that is no object. All fields need a value at the start for that.
        let used = self.local.contains(&f) && first.len() == fields.len() && me.is_none();
        let value = used.then(|| {
            let id = StructId(p.structs.len() as u32);
            p.structs.push(Struct { name: format!("generator {name}"), symbol: String::new(), fields });
            let ty = p.types.intern(Type::Struct(id));
            let f = stepper(p, &name, ty, step, true, span);
            let mut body = out.clone();
            Retype { var: LocalId(0), ty }.block(&mut body);
            let g = &mut p.funcs[f.0 as usize];
            (g.body, g.locals) = (body, locals.clone());
            g.locals[0].ty = ty;
            let close = (!protected.is_empty()).then(|| closer(p, f, ty, step, true, &name, span));
            Value { id, ty, step: f, close, start: first }
        });
        let g = &mut p.funcs[step_fn.0 as usize];
        (g.body, g.locals) = (out, locals);
        if let Some(info) = self.infos.get_mut(&f) {
            info.value = value;
        }
    }
}

/// What a field of the base class holds before the first step. A function without a result gives none.
fn base_start(p: &Program, t: TypeId, span: Span) -> Expr {
    if let Type::Optional(step) = p.types.get(t) {
        if let Type::Tuple(ts) = p.types.get(*step) {
            if let [part] = ts[..] {
                let none = ex(ExprKind::None, part, span);
                let step = ex(ExprKind::TupleLit(vec![none]), *step, span);
                return ex(ExprKind::Some(Box::new(step)), t, span);
            }
        }
    }
    natural(&p.types, t, span).unwrap_or(int(0, span))
}

fn class_of(p: &Program, t: TypeId) -> ClassId {
    match p.types.get(t) {
        Type::Class(c) => *c,
        t => unreachable!("{t:?} is no class"),
    }
}

/// A step function without its body.
fn stepper(p: &mut Program, name: &str, this: TypeId, ret: TypeId, inout: bool, span: Span) -> FuncId {
    p.funcs.push(Func {
        name: format!("{name} next"),
        symbol: String::new(),
        params: vec![LocalId(0)],
        captures: vec![],
        ret,
        locals: vec![Local { name: "self".into(), ty: this, boxed: false, mutated: false, hidden: false }],
        body: vec![],
        raises: false,
        self_inout: inout,
        is_closure: false,
        origin: None,
        called: None,
        called_as: None,
        export: None,
        defaults: vec![],
        span,
    });
    FuncId(p.funcs.len() as u32 - 1)
}

/// The variable has another type.
struct Retype {
    var: LocalId,
    ty: TypeId,
}

impl Visit for Retype {
    fn expr(&mut self, e: &mut Expr) {
        walk_expr(self, e);
        if matches!(e.kind, ExprKind::Local(l) if l == self.var) {
            e.ty = self.ty;
        }
    }
}

/// How a function uses the generator in one of its variables.
struct Use {
    ty: TypeId,
    step: FuncId,
    close: Option<FuncId>,
    /// The struct and its first values; an object otherwise.
    start: Option<(StructId, Vec<Start>)>,
}

struct Consume<'a> {
    vars: HashMap<LocalId, Use>,
    locals: &'a mut Vec<Local>,
}

impl Consume<'_> {
    /// The value for the variable, made from the call that would create the object.
    fn create(&mut self, u: LocalId, call: Expr) -> Expr {
        let (ty, span) = (self.vars[&u].ty, call.span);
        let Some((id, start)) = self.vars[&u].start.clone() else {
            return ex(ExprKind::Downcast(Box::new(call)), ty, span);
        };
        let ExprKind::Call(_, args) = call.kind else { unreachable!("a generator is created by a call") };
        let mut ss = vec![];
        let all = (0..args.len()).all(|i| start.iter().any(|s| matches!(s, Start::Input(j) if *j == i)));
        let mut args: Vec<Option<Expr>> = if all {
            args.into_iter().map(Some).collect()
        } else {
            // An argument that is not needed may still do something.
            let mut keep = |a: Expr| {
                self.locals.push(Local { name: "arg".into(), ty: a.ty, boxed: false, mutated: false, hidden: false });
                let l = LocalId(self.locals.len() as u32 - 1);
                let ty = a.ty;
                ss.push(st(StmtKind::Let(l, Some(a)), span));
                Some(local(l, ty, span))
            };
            args.into_iter().map(&mut keep).collect()
        };
        let fields = start
            .into_iter()
            .map(|s| match s {
                Start::Input(i) => args[i].take().expect("each parameter has one field"),
                Start::Value(v) => v,
            })
            .collect();
        let made = ex(ExprKind::StructLit(id, fields), ty, span);
        if ss.is_empty() { made } else { ex(ExprKind::Block(ss, Box::new(made)), ty, span) }
    }
}

impl Visit for Consume<'_> {
    fn expr(&mut self, e: &mut Expr) {
        walk_expr(self, e);
        if let ExprKind::Call(f, args) = &mut e.kind {
            if let Some(Expr { kind: ExprKind::Local(l), ty, .. }) = args.first_mut() {
                if let Some(u) = self.vars.get(l) {
                    (*f, *ty) = (u.step, u.ty);
                }
            }
        }
    }

    fn block(&mut self, b: &mut Block) {
        b.iter_mut().for_each(|s| self.stmt(s));
        // The generator ends with the block, also on targets where objects do not notice that.
        for i in (0..b.len()).rev() {
            let StmtKind::Let(l, _) = b[i].kind else { continue };
            let Some((u, close)) = self.vars.get(&l).and_then(|u| Some((u, u.close?))) else { continue };
            let span = b[i].span;
            let call = ex(ExprKind::Call(close, vec![local(l, u.ty, span)]), TypeTable::UNIT, span);
            let body = b.split_off(i + 1);
            b.push(st(StmtKind::Try { body, catches: vec![], finally: Some(vec![st(StmtKind::Expr(call), span)]) }, span));
        }
    }

    fn stmt(&mut self, s: &mut Stmt) {
        walk_stmt(self, s);
        if let StmtKind::Let(l, Some(v)) = &mut s.kind {
            if self.vars.contains_key(l) {
                let call = std::mem::replace(v, int(0, s.span));
                *v = self.create(*l, call);
            }
        }
    }
}

struct Closing {
    marker: Option<FuncId>,
    answer: ExprKind,
}

impl Visit for Closing {
    fn expr(&mut self, e: &mut Expr) {
        match &e.kind {
            ExprKind::Call(f, _) if Some(*f) == self.marker => e.kind = self.answer.clone(),
            _ => walk_expr(self, e),
        }
    }
}

/// `__del__` of a generator with `finally` blocks: lets the function leave from where it stopped.
fn closer(p: &mut Program, step: FuncId, this_ty: TypeId, step_ty: TypeId, inout: bool, name: &str, span: Span) -> FuncId {
    let error_ty = p.types.intern(Type::Class(p.error_class));
    let this = local(LocalId(0), this_ty, span);
    let state = ex(ExprKind::Field(Box::new(this.clone()), STATE), INT, span);
    let ask = ex(ExprKind::Binary(BinOp::Sub, Box::new(int(-1, span)), Box::new(state.clone())), INT, span);
    let run = vec![
        st(StmtKind::Assign(state.clone(), ask), span),
        st(StmtKind::Expr(ex(ExprKind::Call(step, vec![this]), step_ty, span)), span),
    ];
    let message = ex(ExprKind::Field(Box::new(local(LocalId(1), error_ty, span)), 0), TypeTable::STR, span);
    let text = |s: String| ex(ExprKind::Str(s.into()), TypeTable::STR, span);
    let shown = name.split(['(', '~']).next().unwrap_or(name);
    let report = StmtKind::Print {
        parts: vec![text(format!("error while the generator {shown} was closed: ")), message, text("\n".into())],
        stderr: true,
    };
    let catches = vec![Catch { class: p.error_class, var: Some(LocalId(1)), body: vec![st(report, span)] }];
    let body = vec![when(cmp(BinOp::Gt, state, int(0, span)), vec![st(StmtKind::Try { body: run, catches, finally: None }, span)], span)];
    let local = |name: &str, ty| Local { name: name.into(), ty, boxed: false, mutated: false, hidden: false };
    p.funcs.push(Func {
        name: format!("{name} close"),
        symbol: String::new(),
        params: vec![LocalId(0)],
        captures: vec![],
        ret: TypeTable::UNIT,
        locals: vec![local("self", this_ty), local("e", error_ty)],
        body,
        raises: false,
        self_inout: inout,
        is_closure: false,
        origin: None,
        called: None,
        called_as: None,
        export: None,
        defaults: vec![],
        span,
    });
    FuncId(p.funcs.len() as u32 - 1)
}

/// Reads of the running closure become reads of a variable.
struct OwnClosure {
    to: LocalId,
    ty: Option<TypeId>,
}

impl Visit for OwnClosure {
    fn expr(&mut self, e: &mut Expr) {
        walk_expr(self, e);
        if matches!(e.kind, ExprKind::CurrentClosure) {
            e.kind = ExprKind::Local(self.to);
            self.ty = Some(e.ty);
        }
    }
}

/// Counting loops with a `yield` inside become general loops, so that the counter can be kept.
fn counting_loops(b: &mut Block, locals: &mut Vec<Local>) {
    for s in b.iter_mut() {
        let span = s.span;
        match &mut s.kind {
            StmtKind::If(_, x, y) => {
                counting_loops(x, locals);
                counting_loops(y, locals);
            }
            StmtKind::Loop { body, .. } | StmtKind::ForRange { body, .. } => counting_loops(body, locals),
            StmtKind::Try { body, catches, .. } => {
                counting_loops(body, locals);
                catches.iter_mut().for_each(|c| counting_loops(&mut c.body, locals));
            }
            StmtKind::Block(x) => counting_loops(x, locals),
            _ => {}
        }
        if yields(s) == 0 {
            continue;
        }
        let StmtKind::ForRange { var, start, end, step, body } = &mut s.kind else { continue };
        let (var, step) = (*var, *step);
        let mut new = |name: &str| {
            locals.push(Local { name: name.into(), ty: INT, boxed: false, mutated: false, hidden: false });
            LocalId(locals.len() as u32 - 1)
        };
        let mut body = std::mem::take(body);
        // The loop variable can count itself unless the body changes it.
        let counter = if assigns(&mut body, var) { new("i") } else { var };
        let i = || local(counter, INT, span);
        let mut out = vec![st(StmtKind::Let(counter, Some(start.clone())), span)];
        let end = if matches!(end.kind, ExprKind::Int(_)) {
            end.clone()
        } else {
            let e = new("end");
            out.push(st(StmtKind::Let(e, Some(end.clone())), span));
            local(e, INT, span)
        };
        if counter != var {
            body.insert(0, st(StmtKind::Let(var, Some(i())), span));
        }
        let cond = cmp(if step > 0 { BinOp::Lt } else { BinOp::Gt }, i(), end.clone());
        let mut next = vec![st(StmtKind::OpAssign(i(), BinOp::Add, int(step.into(), span)), span)];
        if step.abs() != 1 {
            // Counting past the end could leave the range of `int`.
            let op = if step > 0 { BinOp::Ge } else { BinOp::Le };
            let last = ex(ExprKind::Binary(BinOp::Sub, Box::new(end.clone()), Box::new(int(step.into(), span))), INT, span);
            let stop = vec![st(StmtKind::Assign(i(), end), span)];
            next = vec![st(StmtKind::If(cmp(op, i(), last), stop, next), span)];
        }
        out.push(st(StmtKind::Loop { cond, body, step: next }, span));
        s.kind = StmtKind::Block(out);
    }
}

/// Adds the watched variables whose block has not ended at a `yield`.
fn in_scope(b: &Block, watched: &HashSet<LocalId>, open: &mut Vec<LocalId>, keep: &mut Set) {
    let mark = open.len();
    for s in b {
        match &s.kind {
            StmtKind::Let(l, _) if watched.contains(l) => open.push(*l),
            StmtKind::Return(Some(_)) => open.iter().for_each(|l| keep.add(*l)),
            StmtKind::If(_, x, y) => {
                in_scope(x, watched, open, keep);
                in_scope(y, watched, open, keep);
            }
            StmtKind::Loop { body, .. } | StmtKind::ForRange { body, .. } => in_scope(body, watched, open, keep),
            StmtKind::Try { body, catches, .. } => {
                in_scope(body, watched, open, keep);
                for c in catches {
                    let mark = open.len();
                    open.extend(c.var.filter(|v| watched.contains(v)));
                    in_scope(&c.body, watched, open, keep);
                    open.truncate(mark);
                }
            }
            StmtKind::Block(x) => in_scope(x, watched, open, keep),
            _ => {}
        }
    }
    open.truncate(mark);
}

/// Variables declared anywhere in a statement.
fn declared(s: &Stmt, out: &mut Vec<LocalId>) {
    let mut all = |b: &Block| b.iter().for_each(|s| declared(s, out));
    match &s.kind {
        StmtKind::If(_, a, b) => {
            all(a);
            all(b);
        }
        StmtKind::Loop { body, .. } | StmtKind::ForRange { body, .. } => all(body),
        StmtKind::Try { body, catches, .. } => {
            all(body);
            catches.iter().for_each(|c| all(&c.body));
            out.extend(catches.iter().filter_map(|c| c.var));
        }
        StmtKind::Block(b) => all(b),
        StmtKind::Let(l, _) => out.push(*l),
        _ => {}
    }
}

impl Gen<'_> {
    fn at(&self, span: Span) -> Expr {
        local(self.at, INT, span)
    }

    /// `at == 0`: the statement runs in the normal course.
    fn running(&self, span: Span) -> Expr {
        cmp(BinOp::Eq, self.at(span), int(0, span))
    }

    fn arrived(&self, span: Span) -> Stmt {
        st(StmtKind::Assign(self.at(span), int(0, span)), span)
    }

    /// Statements in front of a `yield`: skipped on the way back.
    fn run(&mut self, run: &mut Block, fresh: bool, out: &mut Block, more: Vec<Stmt>, span: Span) {
        let mut b = std::mem::take(run);
        b.extend(more);
        if b.is_empty() {
            return;
        }
        if fresh {
            out.extend(b);
        } else {
            out.push(when(self.running(span), b, span));
        }
    }

    /// Ends the lives of watched variables that were declared inside `s`.
    fn release(&mut self, inside: &[LocalId], span: Span) -> Block {
        let mut out = vec![];
        for l in inside.iter().rev().filter(|l| self.watched.contains(l)) {
            let Some(k) = self.kept.get(l) else { continue };
            let ty = self.p.types.intern(Type::Optional(self.locals[l.0 as usize].ty));
            let field = ex(ExprKind::Field(Box::new(local(self.this, self.this_ty, span)), k.field), ty, span);
            out.push(st(StmtKind::Assign(field, ex(ExprKind::None, ty, span)), span));
        }
        out
    }

    /// Translates a block. `fresh`: `at` is 0 for certain; true at the end when it is then.
    fn block(&mut self, b: Block, fresh: &mut bool) -> Block {
        let mut left = yields_in(&b);
        if left == 0 {
            return b;
        }
        *fresh = false;
        // Variables that later statements use must not be declared inside an `if at == 0`.
        let mut later: Vec<HashSet<LocalId>> = vec![];
        let mut b = b;
        let mut seen = Mentions::default();
        for s in b.iter_mut().rev() {
            later.push(seen.0.clone());
            seen.stmt(s);
        }
        later.reverse();
        let last = self.next + left - 1;
        let (mut out, mut run): (Block, Block) = (vec![], vec![]);
        // Position in `later` of the end of the current run.
        let ends: Vec<usize> = {
            let n = b.len();
            let mut ends = vec![n - 1; n];
            for i in (0..n - 1).rev() {
                ends[i] = if yields(&b[i]) == 0 { ends[i + 1] } else { i };
                if yields(&b[i]) == 0 && yields(&b[i + 1]) > 0 && !matches!(b[i + 1].kind, StmtKind::Return(Some(_))) {
                    ends[i] = i;
                }
            }
            ends
        };
        for (i, s) in b.into_iter().enumerate() {
            let span = s.span;
            let count = yields(&s);
            if count == 0 {
                let s = match s.kind {
                    StmtKind::Let(l, v) if !*fresh && !self.kept.contains_key(&l) && later[ends[i]].contains(&l) => {
                        let ty = self.locals[l.0 as usize].ty;
                        out.push(st(StmtKind::Let(l, None), span));
                        match v {
                            Some(v) => st(StmtKind::Assign(local(l, ty, span), v), span),
                            None => continue,
                        }
                    }
                    kind => Stmt { kind, span },
                };
                run.push(s);
                continue;
            }
            left -= count;
            let more = left > 0;
            if let StmtKind::Return(Some(e)) = s.kind {
                let k = self.next;
                self.next += 1;
                let state = ex(ExprKind::Field(Box::new(local(self.this, self.this_ty, span)), STATE), INT, span);
                let mut stop = vec![];
                // The value is computed first: it may raise, which ends the generator.
                let e = if matches!(&e.kind, ExprKind::Some(x) if is_plain(x)) {
                    e
                } else {
                    self.locals.push(Local { name: "value".into(), ty: self.step, boxed: false, mutated: false, hidden: false });
                    let l = LocalId(self.locals.len() as u32 - 1);
                    stop.push(st(StmtKind::Let(l, Some(e)), span));
                    local(l, self.step, span)
                };
                stop.push(st(StmtKind::Assign(state, int(k.into(), span)), span));
                let closes = self.guarded && !self.is_async;
                if self.guarded {
                    self.tells = true;
                    if closes {
                        self.protected.push(k);
                    }
                    let yes = ex(ExprKind::Bool(true), BOOL, span);
                    stop.push(st(StmtKind::Assign(local(self.pausing, BOOL, span), yes), span));
                }
                stop.push(st(StmtKind::Return(Some(e)), span));
                self.run(&mut run, false, &mut out, stop, span);
                if more {
                    let here = cmp(BinOp::Eq, self.at(span), int(k.into(), span));
                    let mut then = vec![self.arrived(span)];
                    if closes {
                        then.push(self.leave(span));
                    }
                    out.push(when(here, then, span));
                } else {
                    out.push(self.arrived(span));
                    if closes {
                        out.push(self.leave(span));
                    }
                    *fresh = true;
                }
                continue;
            }
            self.run(&mut run, false, &mut out, vec![], span);
            let mut inside = vec![];
            declared(&s, &mut inside);
            let hi = self.next + count - 1;
            let mut ss = self.compound(s, &inside);
            ss.extend(self.release(&inside, span));
            if more {
                let near = cmp(BinOp::Le, self.at(span), int(hi.into(), span));
                out.push(when(near, ss, span));
            } else {
                out.extend(ss);
                *fresh = true;
            }
        }
        debug_assert_eq!(self.next, last + 1);
        out.extend(run);
        out
    }

    /// `if closing: return`
    fn leave(&self, span: Span) -> Stmt {
        when(local(self.closing, BOOL, span), vec![st(StmtKind::Return(None), span)], span)
    }

    /// A statement with `yield`s inside. Runs when `at` is 0 or the number of one of them.
    fn compound(&mut self, s: Stmt, inside: &[LocalId]) -> Block {
        let span = s.span;
        let kind = match s.kind {
            StmtKind::Block(b) => StmtKind::Block(self.block(b, &mut false)),
            StmtKind::If(c, a, b) => {
                let (x, y) = (yields_in(&a), yields_in(&b));
                let hi = self.next + x - u32::from(x > 0);
                let c = if y == 0 {
                    or(not(self.running(span)), c)
                } else if x == 0 {
                    and(self.running(span), c)
                } else {
                    let first = cmp(BinOp::Le, self.at(span), int(hi.into(), span));
                    ex(ExprKind::Cond(Box::new(self.running(span)), Box::new(c), Box::new(first)), BOOL, span)
                };
                let a = self.block(a, &mut false);
                let b = self.block(b, &mut false);
                StmtKind::If(c, a, b)
            }
            StmtKind::Loop { cond, body, step } => {
                let cond = if matches!(cond.kind, ExprKind::Bool(true)) { cond } else { or(not(self.running(span)), cond) };
                let body = self.block(body, &mut false);
                let mut next = self.release(inside, span);
                next.extend(step);
                StmtKind::Loop { cond, body, step: next }
            }
            StmtKind::Try { body, catches, finally } => return self.attempt(body, catches, finally, span),
            // Counting loops were rewritten before.
            kind => kind,
        };
        vec![Stmt { kind, span }]
    }

    fn attempt(&mut self, body: Block, catches: Vec<Catch>, finally: Option<Block>, span: Span) -> Block {
        let outer = self.guarded;
        self.guarded |= finally.is_some();
        let count = yields_in(&body);
        let hi = self.next + count - u32::from(count > 0);
        let mut body = self.block(body, &mut false);
        let mut handlers = vec![];
        let mut moved = vec![];
        let mut which = None;
        for (i, c) in catches.into_iter().enumerate() {
            let count = yields_in(&c.body);
            if count == 0 {
                handlers.push(c);
                continue;
            }
            // The handler goes on after the `try`, where the function can come back to it.
            let w = *which.get_or_insert_with(|| {
                self.locals.push(Local { name: "handler".into(), ty: INT, boxed: false, mutated: false, hidden: false });
                LocalId(self.locals.len() as u32 - 1)
            });
            let n = i as i128 + 1;
            let mut note = vec![];
            let mut start: Block = vec![];
            let mut var = None;
            if let Some(v) = c.var {
                let info = self.locals[v.0 as usize].clone();
                let ty = info.ty;
                self.locals.push(info);
                let caught = LocalId(self.locals.len() as u32 - 1);
                note.push(st(StmtKind::Assign(local(v, ty, span), local(caught, ty, span)), span));
                if !self.kept.contains_key(&v) {
                    start.push(st(StmtKind::Let(v, None), span));
                }
                var = Some(caught);
            }
            note.push(st(StmtKind::Assign(local(w, INT, span), int(n, span)), span));
            handlers.push(Catch { class: c.class, var, body: note });
            let (lo, hi) = (self.next, self.next + count - 1);
            let back = and(cmp(BinOp::Ge, self.at(span), int(lo.into(), span)), cmp(BinOp::Le, self.at(span), int(hi.into(), span)));
            let chosen = or(cmp(BinOp::Eq, local(w, INT, span), int(n, span)), back);
            let b = self.block(c.body, &mut false);
            moved.push((start, when(chosen, b, span)));
        }
        self.guarded = outer;
        let mut out = vec![];
        if let Some(w) = which {
            let first = if count > 0 { cmp(BinOp::Le, self.at(span), int(hi.into(), span)) } else { self.running(span) };
            let inner = st(StmtKind::Try { body, catches: handlers, finally: None }, span);
            handlers = vec![];
            body = vec![st(StmtKind::Let(w, Some(int(0, span))), span)];
            let mut tests = vec![];
            for (start, test) in moved {
                body.extend(start);
                tests.push(test);
            }
            body.push(when(first, vec![inner], span));
            body.extend(tests);
        }
        match finally {
            Some(f) => {
                self.tells = true;
                let stop = local(self.pausing, BOOL, span);
                let finally = Some(vec![when(not(stop), f, span)]);
                out.push(st(StmtKind::Try { body, catches: handlers, finally }, span));
            }
            None if handlers.is_empty() => out.push(st(StmtKind::Block(body), span)),
            None => out.push(st(StmtKind::Try { body, catches: handlers, finally: None }, span)),
        }
        out
    }
}

/// Computing the value cannot raise and changes nothing.
fn is_plain(e: &Expr) -> bool {
    match &e.kind {
        ExprKind::Int(_) | ExprKind::Float(_) | ExprKind::Bool(_) | ExprKind::Str(_) | ExprKind::None | ExprKind::Local(_) => true,
        ExprKind::Some(a) | ExprKind::Upcast(a) | ExprKind::Cast(a) => is_plain(a),
        ExprKind::Unary(_, a) | ExprKind::Field(a, _) | ExprKind::TupleField(a, _) => is_plain(a),
        ExprKind::Binary(_, a, b) => is_plain(a) && is_plain(b),
        ExprKind::TupleLit(xs) => xs.iter().all(is_plain),
        _ => false,
    }
}

/// Variables that are kept become fields of the generator, and a plain `return` its end.
struct Fields<'a> {
    kept: &'a HashMap<LocalId, Kept>,
    locals: Vec<Local>,
    this: LocalId,
    this_ty: TypeId,
    step: TypeId,
    /// Types of the optional fields, by type of the variable.
    optional: HashMap<TypeId, TypeId>,
}

impl Fields<'_> {
    fn field(&self, k: Kept, ty: TypeId, span: Span) -> Expr {
        ex(ExprKind::Field(Box::new(local(self.this, self.this_ty, span)), k.field), ty, span)
    }
}

impl Visit for Fields<'_> {
    fn expr(&mut self, e: &mut Expr) {
        walk_expr(self, e);
        let span = e.span;
        match &mut e.kind {
            ExprKind::Local(l) => {
                let Some(k) = self.kept.get(l).copied() else { return };
                if k.wrapped {
                    let opt = self.optional[&e.ty];
                    let expr = Box::new(self.field(k, opt, span));
                    e.kind = ExprKind::Unwrap { expr, checked: false };
                } else {
                    e.kind = self.field(k, e.ty, span).kind;
                }
            }
            ExprKind::Closure { captures, .. } => {
                let mut ss = vec![];
                for c in captures.iter_mut() {
                    if !self.kept.contains_key(c) {
                        continue;
                    }
                    let info = self.locals[c.0 as usize].clone();
                    let mut value = local(*c, info.ty, span);
                    self.locals.push(info);
                    *c = LocalId(self.locals.len() as u32 - 1);
                    self.expr(&mut value);
                    ss.push(st(StmtKind::Let(*c, Some(value)), span));
                }
                if !ss.is_empty() {
                    let ty = e.ty;
                    let closure = std::mem::replace(e, int(0, span));
                    *e = ex(ExprKind::Block(ss, Box::new(closure)), ty, span);
                }
            }
            _ => {}
        }
    }

    fn stmt(&mut self, s: &mut Stmt) {
        let span = s.span;
        match &mut s.kind {
            StmtKind::Let(l, v) if self.kept.contains_key(l) => {
                let place = local(*l, self.locals[l.0 as usize].ty, span);
                s.kind = match v.take() {
                    Some(v) => StmtKind::Assign(place, v),
                    None => StmtKind::Block(vec![]),
                };
                self.stmt(s);
            }
            StmtKind::Assign(Expr { kind: ExprKind::Local(l), ty, .. }, v) if self.kept.get(l).is_some_and(|k| k.wrapped) => {
                let (k, opt) = (self.kept[l], self.optional[ty]);
                self.expr(v);
                let some = ex(ExprKind::Some(Box::new(v.clone())), opt, span);
                s.kind = StmtKind::Assign(self.field(k, opt, span), some);
            }
            StmtKind::Return(v @ None) => *v = Some(ex(ExprKind::None, self.step, span)),
            _ => walk_stmt(self, s),
        }
    }
}
