//! Generators that are created and used up in one place.
//!
//! A generator is an object with a virtual method for the next element, because most code cannot
//! know which function made it. Where a function creates one only to run through it, nothing of that
//! is necessary: the state becomes a struct in a variable and the step function is called directly.
//! The steps are
//!
//! * [`lift`]: anonymous generators that are called at once become ordinary functions,
//! * [`forward`]: calls of functions that only call a generator skip those,
//! * [`one_name`]: several loops over the same generator use one variable for it,
//! * [`specialise`]: functions such as `any` are copied for the generator they are called with, so
//!   that the generator is created where it is used,
//! * [`consumers`]: finds the variables that hold such generators.

use crate::lower::{ex, st};
use crate::walk::{walk_expr, walk_stmt, Visit};
use wear_syntax::map::{HashMap, HashSet};
use wear_ir::*;

/// Runs a visitor over the bodies of all functions.
pub fn all_bodies(p: &mut Program, v: &mut impl Visit) {
    for f in &mut p.funcs {
        v.block(&mut f.body);
    }
}

/// Gives the variables of a body new numbers.
pub struct Renumber(pub Vec<LocalId>);

impl Renumber {
    fn id(&self, l: &mut LocalId) {
        *l = self.0[l.0 as usize];
    }
}

impl Visit for Renumber {
    fn expr(&mut self, e: &mut Expr) {
        walk_expr(self, e);
        match &mut e.kind {
            ExprKind::Local(l) => self.id(l),
            ExprKind::Closure { captures, .. } => captures.iter_mut().for_each(|l| self.id(l)),
            _ => {}
        }
    }
    fn stmt(&mut self, s: &mut Stmt) {
        walk_stmt(self, s);
        match &mut s.kind {
            StmtKind::Let(l, _) => self.id(l),
            StmtKind::ForRange { var, .. } => self.id(var),
            StmtKind::Try { catches, .. } => catches.iter_mut().filter_map(|c| c.var.as_mut()).for_each(|l| self.id(l)),
            _ => {}
        }
    }
}

// ----------------------------------------------------------- anonymous generators

/// Generator expressions are closures that are called where they are written. The captured
/// variables become parameters.
pub fn lift(p: &mut Program, gens: &[FuncId]) {
    #[derive(Default)]
    struct Closures {
        called: HashSet<FuncId>,
        other: HashSet<FuncId>,
    }
    impl Visit for Closures {
        fn expr(&mut self, e: &mut Expr) {
            match &mut e.kind {
                ExprKind::CallClosure(f, args) if matches!(f.kind, ExprKind::Closure { .. }) => {
                    if let ExprKind::Closure { func, .. } = &f.kind {
                        self.called.insert(*func);
                    }
                    args.iter_mut().for_each(|a| self.expr(a));
                }
                ExprKind::Closure { func, .. } => {
                    self.other.insert(*func);
                }
                _ => walk_expr(self, e),
            }
        }
    }
    struct Recursive(bool);
    impl Visit for Recursive {
        fn expr(&mut self, e: &mut Expr) {
            self.0 |= matches!(e.kind, ExprKind::CurrentClosure);
            walk_expr(self, e);
        }
    }
    let mut c = Closures::default();
    all_bodies(p, &mut c);
    let mut lifted: HashMap<FuncId, Vec<TypeId>> = HashMap::default();
    for f in gens {
        let g = &mut p.funcs[f.0 as usize];
        let mut own = Recursive(false);
        own.block(&mut g.body);
        if own.0 || !g.is_closure || !c.called.contains(f) || c.other.contains(f) {
            continue;
        }
        let first: Vec<LocalId> = g.params.iter().chain(&g.captures).copied().collect();
        let rest = (0..g.locals.len() as u32).map(LocalId).filter(|l| !first.contains(l));
        let order: Vec<LocalId> = first.iter().copied().chain(rest).collect();
        let mut to = vec![LocalId(0); order.len()];
        for (i, l) in order.iter().enumerate() {
            to[l.0 as usize] = LocalId(i as u32);
        }
        Renumber(to).block(&mut g.body);
        g.locals = order.iter().map(|l| g.locals[l.0 as usize].clone()).collect();
        g.params = (0..first.len() as u32).map(LocalId).collect();
        lifted.insert(*f, g.params[first.len() - g.captures.len()..].iter().map(|l| g.locals[l.0 as usize].ty).collect());
        g.captures.clear();
        g.is_closure = false;
    }
    struct Calls(HashMap<FuncId, Vec<TypeId>>);
    impl Visit for Calls {
        fn expr(&mut self, e: &mut Expr) {
            walk_expr(self, e);
            let ExprKind::CallClosure(f, args) = &mut e.kind else { return };
            let ExprKind::Closure { func, captures } = &f.kind else { return };
            let Some(types) = self.0.get(func) else { return };
            let mut args = std::mem::take(args);
            args.extend(captures.iter().zip(types).map(|(l, t)| ex(ExprKind::Local(*l), *t, e.span)));
            e.kind = ExprKind::Call(*func, args);
        }
    }
    if !lifted.is_empty() {
        all_bodies(p, &mut Calls(lifted));
    }
}

/// Calls of functions that only hand their parameters on to a generator, such as `map` for
/// generators, become calls of the generator.
pub fn forward(p: &mut Program, gens: &[FuncId]) {
    let mut to: HashMap<FuncId, FuncId> = HashMap::default();
    for (i, f) in p.funcs.iter().enumerate() {
        let [Stmt { kind: StmtKind::Return(Some(Expr { kind: ExprKind::Call(g, args), .. })), .. }] = &f.body[..] else { continue };
        let same = args.len() == f.params.len()
            && args.iter().zip(&f.params).all(|(a, p)| matches!(a.kind, ExprKind::Local(l) if l == *p));
        if same && gens.contains(g) && !f.is_closure && !f.self_inout {
            to.insert(FuncId(i as u32), *g);
        }
    }
    struct Calls(HashMap<FuncId, FuncId>);
    impl Visit for Calls {
        fn expr(&mut self, e: &mut Expr) {
            walk_expr(self, e);
            if let ExprKind::Call(f, _) = &mut e.kind {
                *f = self.0.get(f).copied().unwrap_or(*f);
            }
        }
    }
    if !to.is_empty() {
        all_bodies(p, &mut Calls(to));
    }
}

// ------------------------------------------------------------------- one variable

/// Every `for x in xs` copies `xs` to a variable of its own, and `iter(xs)` is `xs` itself for a
/// generator. Copies that are only asked for elements are replaced by the variable they come from.
/// A single copy stays: the steps below know what to do with it.
pub fn one_name(p: &mut Program, steppers: &HashSet<FuncId>) {
    struct Unwrap(HashSet<FuncId>);
    impl Visit for Unwrap {
        fn expr(&mut self, e: &mut Expr) {
            walk_expr(self, e);
            if let ExprKind::Call(f, args) = &mut e.kind {
                if self.0.contains(f) {
                    *e = args.remove(0);
                }
            }
        }
    }
    struct Copies<'a> {
        steppers: &'a HashSet<FuncId>,
        /// (copy, original)
        found: Vec<(LocalId, LocalId)>,
        declared: HashSet<LocalId>,
        bad: HashSet<LocalId>,
    }
    impl Visit for Copies<'_> {
        fn expr(&mut self, e: &mut Expr) {
            match &e.kind {
                ExprKind::Call(f, args) if self.steppers.contains(f) && matches!(args[0].kind, ExprKind::Local(_)) => {}
                ExprKind::Local(l) => {
                    self.bad.insert(*l);
                }
                ExprKind::Closure { captures, .. } => self.bad.extend(captures),
                _ => walk_expr(self, e),
            }
        }
        fn stmt(&mut self, s: &mut Stmt) {
            if let StmtKind::Let(l, init) = &s.kind {
                if !self.declared.insert(*l) {
                    self.bad.insert(*l);
                }
                if let Some(Expr { kind: ExprKind::Local(from), .. }) = init {
                    return self.found.push((*l, *from));
                }
            }
            walk_stmt(self, s);
        }
    }
    struct Without<'a>(&'a HashMap<LocalId, LocalId>);
    impl Visit for Without<'_> {
        fn block(&mut self, b: &mut Block) {
            b.retain(|s| !matches!(&s.kind, StmtKind::Let(l, _) if self.0.contains_key(l)));
            b.iter_mut().for_each(|s| self.stmt(s));
        }
    }
    let itself = |f: &Func| match &f.body[..] {
        [Stmt { kind: StmtKind::Return(Some(Expr { kind: ExprKind::Local(l), .. })), .. }] => f.params[..] == [*l] && !f.is_closure && !f.self_inout,
        _ => false,
    };
    let same = p.funcs.iter().enumerate().filter(|(_, f)| itself(f)).map(|(i, _)| FuncId(i as u32)).collect();
    all_bodies(p, &mut Unwrap(same));
    for f in &mut p.funcs {
        let mut c = Copies { steppers, found: vec![], declared: f.params.iter().copied().collect(), bad: HashSet::default() };
        c.block(&mut f.body);
        c.bad.extend((0..f.locals.len()).filter(|i| f.locals[*i].boxed).map(|i| LocalId(i as u32)));
        // A copy that is used in another way spoils its original, and that all other copies.
        while c.found.iter().any(|(l, from)| c.bad.contains(l) != c.bad.contains(from)) {
            for (l, from) in &c.found {
                if c.bad.contains(l) || c.bad.contains(from) {
                    c.bad.extend([*l, *from]);
                }
            }
        }
        c.found.retain(|x| !c.bad.contains(&x.0));
        let mut to = HashMap::default();
        for (l, from) in &c.found {
            // The copy of a copy comes after it.
            let first = to.get(from).copied().unwrap_or(*from);
            to.insert(*l, first);
        }
        let firsts: Vec<LocalId> = to.values().copied().collect();
        to.retain(|_, first| firsts.iter().filter(|x| *x == first).count() > 1);
        if !to.is_empty() {
            Without(&to).block(&mut f.body);
            Renumber((0..f.locals.len() as u32).map(LocalId).map(|l| to.get(&l).copied().unwrap_or(l)).collect()).block(&mut f.body);
        }
    }
}

// ---------------------------------------------------------------- specialisation

/// Copies are made only of functions up to this many expressions.
const SMALL: usize = 160;

/// How often and where a parameter is used.
struct ParamUse {
    param: LocalId,
    mentions: usize,
    in_loop: bool,
    loops: u32,
    size: usize,
    /// The variable it is moved to.
    var: Option<LocalId>,
    /// The function it is handed to, and as which argument.
    passed: Option<(FuncId, usize)>,
}

impl Visit for ParamUse {
    fn expr(&mut self, e: &mut Expr) {
        self.size += 1;
        match &e.kind {
            ExprKind::Local(l) if *l == self.param => {
                self.mentions += 1;
                self.in_loop |= self.loops > 0;
            }
            ExprKind::Closure { captures, .. } if captures.contains(&self.param) => self.mentions += 2,
            ExprKind::Call(f, args) => {
                let at = args.iter().position(|a| matches!(a.kind, ExprKind::Local(l) if l == self.param));
                self.passed = at.map(|i| (*f, i)).or(self.passed);
            }
            _ => {}
        }
        walk_expr(self, e);
    }
    fn stmt(&mut self, s: &mut Stmt) {
        if let StmtKind::Let(l, Some(e)) = &s.kind {
            if matches!(e.kind, ExprKind::Local(p) if p == self.param) {
                self.var = Some(*l);
            }
        }
        let inside = matches!(s.kind, StmtKind::Loop { .. } | StmtKind::ForRange { .. });
        self.loops += u32::from(inside);
        walk_stmt(self, s);
        self.loops -= u32::from(inside);
    }
}

/// `f` does nothing with its parameter `i` but run through it.
fn runs_through(p: &mut Program, f: FuncId, i: usize, steppers: &HashSet<FuncId>, depth: u32) -> bool {
    let g = &mut p.funcs[f.0 as usize];
    if g.is_closure || g.self_inout || g.export.is_some() || depth > 4 {
        return false;
    }
    let param = g.params[i];
    if g.locals[param.0 as usize].boxed {
        return false;
    }
    let mut body = std::mem::take(&mut g.body);
    let mut u = ParamUse { param, mentions: 0, in_loop: false, loops: 0, size: 0, var: None, passed: None };
    u.block(&mut body);
    let once = u.mentions == 1 && !u.in_loop && u.size <= SMALL;
    let direct = once && u.var.is_some_and(|v| only_steps(&mut body, v, steppers));
    let direct = direct || steps_param(&mut body, &u, steppers);
    p.funcs[f.0 as usize].body = body;
    match u.passed {
        _ if direct => true,
        Some((g, i)) if once => runs_through(p, g, i, steppers, depth + 1),
        _ => false,
    }
}

/// The parameter itself is the variable, as in anonymous generators.
fn steps_param(b: &mut Block, u: &ParamUse, steppers: &HashSet<FuncId>) -> bool {
    u.mentions > 0 && u.size <= SMALL && only_steps(b, u.param, steppers)
}

/// The variable is only asked for elements.
fn only_steps(b: &mut Block, var: LocalId, steppers: &HashSet<FuncId>) -> bool {
    let mut c = Candidates { steppers, bad: HashSet::default() };
    c.block(b);
    !c.bad.contains(&var)
}

/// Collects the variables that are used in any other way than for the next element.
struct Candidates<'a> {
    steppers: &'a HashSet<FuncId>,
    bad: HashSet<LocalId>,
}

impl Visit for Candidates<'_> {
    fn expr(&mut self, e: &mut Expr) {
        match &e.kind {
            ExprKind::Call(f, args) if self.steppers.contains(f) && matches!(args[0].kind, ExprKind::Local(_)) => {}
            ExprKind::Local(l) => {
                self.bad.insert(*l);
            }
            ExprKind::Closure { captures, .. } => self.bad.extend(captures),
            _ => walk_expr(self, e),
        }
    }
}

/// `gens` holds all generator functions and gets the copies of such, and so does `coroutines`.
pub fn specialise(p: &mut Program, gens: &mut Vec<FuncId>, coroutines: &mut HashMap<FuncId, LocalId>, steppers: &HashSet<FuncId>) {
    let mut known: HashSet<FuncId> = gens.iter().copied().collect();
    // (function, parameter, generator) -> copy
    let mut copies: HashMap<(FuncId, usize, FuncId), FuncId> = HashMap::default();
    let mut fit: HashMap<(FuncId, usize), bool> = HashMap::default();
    // A recursive function could be copied for ever longer chains of generators.
    let mut depth: HashMap<FuncId, u32> = HashMap::default();
    let mut at = 0;
    // The copies are looked through as well, and a changed function once more: `any(g(h()))`.
    while at < p.funcs.len() {
        let mut body = std::mem::take(&mut p.funcs[at].body);
        let mut found = vec![];
        Created { gens: &known, found: &mut found }.block(&mut body);
        let mut use_copy: HashMap<(FuncId, usize, FuncId), FuncId> = HashMap::default();
        for key in found {
            let (f, i, g) = key;
            let deep = depth.get(&f).max(depth.get(&g)).copied().unwrap_or(0) + 1;
            // A function that is just being looked at has no body to copy.
            if f.0 as usize == at || deep > 4 || !*fit.entry((f, i)).or_insert_with(|| runs_through(p, f, i, steppers, 0)) {
                continue;
            }
            let copy = *copies.entry(key).or_insert_with(|| copy_for(p, f, i, g, steppers));
            if known.contains(&f) && known.insert(copy) {
                gens.push(copy);
            }
            if let Some(object) = coroutines.get(&f).copied() {
                // The parameters of the generator stand in front of it, instead of the generator.
                let more = p.funcs[g.0 as usize].params.len() as u32;
                coroutines.insert(copy, LocalId(object.0 + more - 1));
            }
            depth.insert(copy, deep);
            use_copy.insert(key, copy);
        }
        if !use_copy.is_empty() {
            Replace { gens: &known, copies: &use_copy }.block(&mut body);
        }
        p.funcs[at].body = body;
        at += usize::from(use_copy.is_empty());
    }
}

/// The first argument that creates a generator.
fn created(args: &[Expr], gens: &HashSet<FuncId>, skip: usize) -> Option<(usize, FuncId)> {
    args.iter().enumerate().skip(skip).find_map(|(i, a)| match a.kind {
        ExprKind::Call(g, _) if gens.contains(&g) => Some((i, g)),
        _ => None,
    })
}

struct Created<'a> {
    gens: &'a HashSet<FuncId>,
    found: &'a mut Vec<(FuncId, usize, FuncId)>,
}

impl Visit for Created<'_> {
    fn expr(&mut self, e: &mut Expr) {
        walk_expr(self, e);
        if let ExprKind::Call(f, args) = &e.kind {
            let mut from = 0;
            while let Some((i, g)) = created(args, self.gens, from) {
                self.found.push((*f, i, g));
                from = i + 1;
            }
        }
    }
}

struct Replace<'a> {
    gens: &'a HashSet<FuncId>,
    copies: &'a HashMap<(FuncId, usize, FuncId), FuncId>,
}

impl Visit for Replace<'_> {
    fn expr(&mut self, e: &mut Expr) {
        walk_expr(self, e);
        let ExprKind::Call(f, args) = &mut e.kind else { return };
        let mut from = 0;
        while let Some((i, g)) = created(args, self.gens, from) {
            from = i + 1;
            let Some(copy) = self.copies.get(&(*f, i, g)) else { continue };
            let ExprKind::Call(_, inner) = args.remove(i).kind else { return };
            args.splice(i..i, inner);
            // Its parameters have other numbers now, so one generator per call is enough.
            *f = *copy;
            return;
        }
    }
}

/// A copy of `f` whose parameter `i` is replaced by those of the generator `g`.
fn copy_for(p: &mut Program, f: FuncId, i: usize, g: FuncId, steppers: &HashSet<FuncId>) -> FuncId {
    let made = &p.funcs[g.0 as usize];
    let given: Vec<Local> = made.params.iter().map(|l| made.locals[l.0 as usize].clone()).collect();
    let (ty, k) = (made.ret, given.len());
    let mut copy = p.funcs[f.0 as usize].clone();
    let n = copy.params.len();
    let param = LocalId(i as u32);
    // The parameter itself moves to the end of the list, where nothing uses it.
    let mut locals: Vec<Local> = copy.locals[..i].to_vec();
    locals.extend(given.iter().cloned().map(|l| Local { boxed: false, mutated: false, ..l }));
    locals.extend(copy.locals[i + 1..].iter().cloned());
    let last = LocalId(locals.len() as u32);
    locals.push(copy.locals[i].clone());
    let to = (0..copy.locals.len())
        .map(|j| match j.cmp(&i) {
            std::cmp::Ordering::Less => LocalId(j as u32),
            std::cmp::Ordering::Equal => last,
            std::cmp::Ordering::Greater => LocalId((j + k - 1) as u32),
        })
        .collect();
    debug_assert_eq!(copy.params[i], param);
    Renumber(to).block(&mut copy.body);
    struct Make {
        param: LocalId,
        g: FuncId,
        ty: TypeId,
        args: Vec<(LocalId, TypeId)>,
    }
    impl Visit for Make {
        fn expr(&mut self, e: &mut Expr) {
            walk_expr(self, e);
            if matches!(e.kind, ExprKind::Local(l) if l == self.param) {
                let args = self.args.iter().map(|(l, t)| ex(ExprKind::Local(*l), *t, e.span)).collect();
                *e = ex(ExprKind::Call(self.g, args), self.ty, e.span);
            }
        }
    }
    let args = given.iter().enumerate().map(|(j, l)| (LocalId((i + j) as u32), l.ty)).collect();
    let mut make = Make { param: last, g, ty, args };
    if only_steps(&mut copy.body, last, steppers) {
        let mut new = ex(ExprKind::Local(last), ty, copy.span);
        make.expr(&mut new);
        copy.body.insert(0, st(StmtKind::Let(last, Some(new)), copy.span));
    } else {
        make.block(&mut copy.body);
    }
    copy.params = (0..(n + k - 1) as u32).map(LocalId).collect();
    copy.locals = locals;
    p.funcs.push(copy);
    FuncId(p.funcs.len() as u32 - 1)
}

// --------------------------------------------------------------------- consumers

/// A variable that is set to a new generator and then only asked for elements.
#[derive(Clone, Copy)]
pub struct Consumer {
    pub var: LocalId,
    pub gen: FuncId,
    /// Declared directly in the statements of an expression, whose value may use what follows.
    pub in_expr: bool,
}

pub fn consumers(f: &mut Func, gens: &HashSet<FuncId>, steppers: &HashSet<FuncId>) -> Vec<Consumer> {
    struct Find<'a> {
        gens: &'a HashSet<FuncId>,
        found: Vec<Consumer>,
        in_expr: bool,
    }
    impl Visit for Find<'_> {
        fn expr(&mut self, e: &mut Expr) {
            if let ExprKind::Block(ss, v) = &mut e.kind {
                for s in ss {
                    self.in_expr = true;
                    self.stmt(s);
                }
                return self.expr(v);
            }
            walk_expr(self, e);
        }
        fn stmt(&mut self, s: &mut Stmt) {
            let in_expr = std::mem::take(&mut self.in_expr);
            if let StmtKind::Let(var, Some(Expr { kind: ExprKind::Call(g, _), .. })) = &s.kind {
                if self.gens.contains(g) {
                    self.found.push(Consumer { var: *var, gen: *g, in_expr });
                }
            }
            walk_stmt(self, s);
        }
    }
    let mut v = Find { gens, found: vec![], in_expr: false };
    v.block(&mut f.body);
    let mut found = v.found;
    if !found.is_empty() {
        let mut c = Candidates { steppers, bad: HashSet::default() };
        c.block(&mut f.body);
        found.retain(|x| !f.locals[x.var.0 as usize].boxed && !c.bad.contains(&x.var));
    }
    found
}
