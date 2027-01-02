//! What lowering must know before it starts: which struct methods change `self`, which variables
//! closures share, and in which block a variable made by a plain assignment has to live.

use crate::check::{Checker, InstKind, LamState, VarInfo, VarKind};
use crate::decls::TypeKind;
use crate::tir::*;
use crate::ty::*;
use wear_syntax::map::{HashMap, HashSet};
use std::rc::Rc;
use wear_syntax::diag::Diag;
use wear_syntax::source::Span;

/// Bodies of closures, moved out of the checker.
pub type LamBodies = HashMap<LamId, Rc<TBlock>>;

pub fn is_struct(c: &Checker, t: Ty) -> bool {
    matches!(c.t.kind_ref(t), TyK::Nom(d, _) if c.d.ty(*d).kind == TypeKind::Struct)
}

/// The variable or global whose own storage changes when something is stored in `place`.
pub fn root<'t>(c: &Checker, place: &'t TExpr) -> &'t TExpr {
    match &place.kind {
        TK::Field(o, _) if is_struct(c, o.ty) => root(c, o),
        TK::Unwrap(o, _) if is_struct(c, place.ty) => root(c, o),
        _ => behind_test(place).unwrap_or(place),
    }
}

fn root_var(c: &Checker, place: &TExpr) -> Option<VarId> {
    match root(c, place).kind {
        TK::Var(v) => Some(v),
        _ => None,
    }
}

/// Calls `f` on every expression and `g` on every statement of a block, inside out for neither:
/// parents come first. Closures are not entered.
pub fn visit<'t>(b: &'t TBlock, f: &mut dyn FnMut(&'t TExpr), g: &mut dyn FnMut(&'t TStmt)) {
    for s in b {
        visit_stmt(s, f, g);
    }
}

fn visit_stmt<'t>(s: &'t TStmt, f: &mut dyn FnMut(&'t TExpr), g: &mut dyn FnMut(&'t TStmt)) {
    g(s);
    let mut es = vec![];
    let mut bs = vec![];
    walk_stmt(s, &mut |e| es.push(e), &mut |b| bs.push(b));
    es.into_iter().for_each(|e| visit_expr(e, f, g));
    bs.into_iter().for_each(|b| visit(b, f, g));
}

pub fn visit_expr<'t>(e: &'t TExpr, f: &mut dyn FnMut(&'t TExpr), g: &mut dyn FnMut(&'t TStmt)) {
    f(e);
    let mut es = vec![];
    let mut ss = vec![];
    walk_expr(e, &mut |e| es.push(e), &mut |s| ss.push(s));
    ss.into_iter().for_each(|s| visit_stmt(s, f, g));
    es.into_iter().for_each(|e| visit_expr(e, f, g));
}

// ------------------------------------------------------------ `self` of structs

/// Finds the struct methods that modify `self`, and reports modifications that would be lost.
pub fn self_changes(c: &mut Checker, lams: &LamBodies) -> HashSet<InstId> {
    let mut found: HashSet<InstId> = HashSet::default();
    let mut calls: Vec<(InstId, InstId)> = vec![];
    // Receivers of calls on structs: checked once it is known which methods change them.
    let mut receivers: Vec<(InstId, InstId, TExpr)> = vec![];
    let mut stores: Vec<(InstId, TExpr)> = vec![];
    let methods: Vec<Option<VarId>> = c
        .insts
        .iter()
        .map(|i| match (&i.kind, &i.body) {
            (InstKind::Fn(f), Some(b)) if c.d.func(*f).has_self() && &**c.d.func(*f).name() != "__init__" => {
                i.params.first().filter(|t| is_struct(c, **t)).and(b.params.first().copied())
            }
            _ => None,
        })
        .collect();
    for (i, inst) in c.insts.iter().enumerate() {
        let Some(body) = &inst.body else { continue };
        let id = InstId(i as u32);
        let mut todo: Vec<&TBlock> = vec![&body.stmts];
        let mut seen: HashSet<LamId> = HashSet::default();
        while let Some(b) = todo.pop() {
            let mut inner = vec![];
            visit(
                b,
                &mut |e| match &e.kind {
                    TK::Lambda(l) => inner.push(*l),
                    TK::Call(m, args) if methods[m.ix()].is_some() => {
                        if let Some(r) = args.first() {
                            receivers.push((id, *m, r.clone()));
                        }
                    }
                    _ => {}
                },
                &mut |s| {
                    if let TS::Assign(p, _) | TS::OpAssign(p, ..) | TS::StrAppend(p, _) = &s.kind {
                        if matches!(p.kind, TK::Field(..)) {
                            stores.push((id, p.clone()));
                        }
                    }
                },
            );
            for l in inner {
                if let (true, Some(b)) = (seen.insert(l), lams.get(&l)) {
                    todo.push(b);
                }
            }
        }
    }
    for (id, place) in &stores {
        if let (Some(this), Some(v)) = (methods[id.ix()], root_var(c, place)) {
            if v == this {
                found.insert(*id);
            }
        }
        check_root(c, *id, root(c, place).clone(), place.span);
    }
    for (id, callee, r) in &receivers {
        if let (Some(this), Some(v)) = (methods[id.ix()], root_var(c, r)) {
            if v == this {
                calls.push((*id, *callee));
            }
        }
    }
    loop {
        let more: Vec<InstId> = calls.iter().filter(|(a, b)| found.contains(b) && !found.contains(a)).map(|x| x.0).collect();
        if more.is_empty() {
            break;
        }
        found.extend(more);
    }
    for (id, callee, r) in receivers {
        if found.contains(&callee) {
            let at = r.span;
            check_root(c, id, root(c, &r).clone(), at);
        }
    }
    found
}

/// Reports changes to constants and to values that nothing holds.
fn check_root(c: &mut Checker, id: InstId, root: TExpr, at: Span) {
    let constant = match &root.kind {
        TK::Var(v) => {
            let v = &c.insts[id.ix()].body.as_ref().expect("checked").vars[v.ix()];
            (v.kind == VarKind::Const).then(|| (v.name.clone(), v.span))
        }
        TK::Global(g) => {
            let g = &c.d.globals[g.ix()];
            g.is_const.then(|| (g.name.clone(), g.span))
        }
        TK::Index(..) | TK::DictIndex(..) => None,
        TK::Field(o, _) if !is_struct(c, o.ty) => None,
        _ => {
            let d = Diag::error(at, "this changes only a temporary copy of the struct", "ini hanya mengubah salinan sementara dari struct")
                .help("store the struct in a variable first", "simpan dulu struct-nya di sebuah variabel");
            c.insts[id.ix()].diags.push(d);
            return;
        }
    };
    if let Some((name, span)) = constant {
        let d = Diag::error(at, format!("`{name}` is a constant and cannot be changed"), format!("`{name}` adalah konstanta dan tidak bisa diubah"))
            .note(span, "defined here", "didefinisikan di sini")
            .help("declare it with `var` instead of `const`", "deklarasikan dengan `var` (`ubah`), bukan `const` (`tetap`)");
        c.insts[id.ix()].diags.push(d);
    }
}

// ------------------------------------------------------------------- variables

#[derive(Clone, Copy, Debug)]
pub struct Step {
    pub block: *const TBlock,
    pub stmt: usize,
    /// Number of loops around the block.
    loops: usize,
}

#[derive(Clone, Default, Debug)]
pub struct Use {
    /// Declared by a `Let`, a loop, a handler or as a parameter.
    pub explicit: bool,
    /// Innermost block around all uses, with the first statement that uses the variable.
    path: Vec<Step>,
    seen: bool,
    /// Loops around the declaration.
    depth: usize,
    /// Position in the program text and enclosing loops of every assignment and every capture.
    assigns: Vec<(u32, Vec<u32>)>,
    captures: Vec<(u32, Vec<u32>)>,
    /// Assigned inside a closure that captured it.
    pub inner_assign: bool,
    /// The variable is never assigned again and holds this local function.
    pub closure: Option<LamId>,
    /// Lives in a cell that closures share.
    pub boxed: bool,
}

impl Use {
    pub fn is_assigned(&self) -> bool {
        !self.assigns.is_empty()
    }
}

#[derive(Default)]
pub struct Uses {
    pub vars: Vec<Use>,
    /// Variables of enclosing functions that a closure uses, itself or through inner closures.
    pub captures: HashMap<LamId, Vec<VarId>>,
    /// Local functions that inner closures refer to.
    pub alias: HashSet<LamId>,
    /// Variables to declare: block, statement, variable.
    pub places: HashMap<*const TBlock, Vec<(usize, VarId)>>,
}

struct WFrame {
    lam: Option<LamId>,
    path: Vec<Step>,
    loops: Vec<u32>,
}

struct Walk<'t, 'a> {
    c: &'t Checker<'a>,
    vars: &'t [VarInfo<'a>],
    lams: &'t LamBodies,
    changes: &'t HashSet<InstId>,
    out: Uses,
    frames: Vec<WFrame>,
    seq: u32,
    loop_ids: u32,
}

pub fn analyse<'a>(
    c: &Checker<'a>,
    vars: &[VarInfo<'a>],
    params: &[VarId],
    body: &TBlock,
    lams: &LamBodies,
    changes: &HashSet<InstId>,
) -> Uses {
    let mut w = Walk {
        c,
        vars,
        lams,
        changes,
        out: Uses { vars: vec![Use::default(); vars.len()], ..Uses::default() },
        frames: vec![WFrame { lam: None, path: vec![], loops: vec![] }],
        seq: 0,
        loop_ids: 0,
    };
    for p in params {
        w.out.vars[p.ix()].explicit = true;
    }
    // A variable that holds a local function and is never assigned: found before the main pass,
    // because uses inside the function itself come first.
    let mut stored: HashMap<VarId, (u32, Option<LamId>)> = HashMap::default();
    let mut todo: Vec<&TBlock> = vec![body];
    let mut seen: HashSet<LamId> = HashSet::default();
    while let Some(b) = todo.pop() {
        let mut inner = vec![];
        visit(
            b,
            &mut |e| {
                if let TK::Lambda(l) = &e.kind {
                    inner.push(*l);
                }
            },
            &mut |s| match &s.kind {
                TS::Let(v, Some(x)) => {
                    let e = stored.entry(*v).or_default();
                    e.0 += 1;
                    if let TK::Lambda(l) = x.kind {
                        e.1 = Some(l);
                    }
                }
                TS::Assign(p, _) => {
                    if let TK::Var(v) = p.kind {
                        stored.entry(v).or_default().0 += 1;
                    }
                }
                _ => {}
            },
        );
        for l in inner {
            if let (true, Some(b)) = (seen.insert(l), lams.get(&l)) {
                todo.push(b);
            }
        }
    }
    for (v, (n, l)) in stored {
        if n == 1 && vars[v.ix()].def.is_some() {
            w.out.vars[v.ix()].closure = l;
        }
    }
    w.block(body);
    let mut out = w.out;
    for (i, u) in out.vars.iter_mut().enumerate() {
        if !u.explicit {
            // The variable belongs to the whole function: closures made in different rounds of a
            // loop share it.
            if !u.captures.is_empty() && u.closure.is_none() {
                while u.path.len() > 1 && u.path.last().is_some_and(|s| s.loops > 0) {
                    u.path.pop();
                }
            }
            if let Some(s) = u.path.last() {
                u.depth = s.loops;
                out.places.entry(s.block).or_default().push((s.stmt, VarId(i as u32)));
            }
        }
        let depth = u.depth;
        u.boxed = u.inner_assign && !u.captures.is_empty()
            || u.assigns.iter().any(|(a, al)| {
                u.captures.iter().any(|(c, cl)| {
                    a > c || al.iter().zip(cl).skip(depth).take_while(|(x, y)| x == y).next().is_some()
                })
            });
    }
    for v in out.places.values_mut() {
        v.sort();
    }
    out
}

impl<'t> Walk<'t, '_> {
    fn top(&mut self) -> &mut WFrame {
        self.frames.last_mut().expect("a frame")
    }

    fn frame_of(&self, v: VarId) -> usize {
        let owner = self.vars[v.ix()].owner;
        self.frames.iter().rposition(|f| f.lam == owner).unwrap_or(self.frames.len() - 1)
    }

    /// A local function that calls one defined after it makes that closure itself when it needs
    /// it, from what both use: two closures that hold each other would never be freed.
    fn later_function(&mut self, l: LamId) {
        let mut seen = HashSet::from_iter([l]);
        let mut todo = vec![l];
        let mut found = vec![];
        while let Some(l) = todo.pop() {
            let Some(b) = self.lams.get(&l) else { continue };
            let mut inner = vec![];
            visit(
                b,
                &mut |e| match e.kind {
                    TK::Lambda(m) => inner.push(m),
                    TK::Var(w) => match self.out.vars[w.ix()].closure {
                        Some(m) if !self.out.vars[w.ix()].explicit => inner.push(m),
                        _ if !found.contains(&w) => found.push(w),
                        _ => {}
                    },
                    _ => {}
                },
                &mut |_| {},
            );
            todo.extend(inner.into_iter().filter(|m| seen.insert(*m)));
        }
        for w in found {
            if self.vars[w.ix()].owner.is_some_and(|o| seen.contains(&o)) {
                continue;
            }
            self.used(w);
            let own = self.out.vars[w.ix()].closure;
            if own.is_some() && self.frames.iter().any(|f| f.lam == own) {
                self.out.alias.extend(own);
            }
        }
    }

    /// The variable is used at the current point.
    fn used(&mut self, v: VarId) {
        self.seq += 1;
        let home = self.frame_of(v);
        let last = self.frames.len() - 1;
        if let (true, false, Some(l)) = (home < last, self.out.vars[v.ix()].explicit, self.out.vars[v.ix()].closure) {
            return self.later_function(l);
        }
        if home < last {
            // The function a variable holds knows itself.
            let own = self.out.vars[v.ix()].closure.and_then(|l| self.frames.iter().rposition(|f| f.lam == Some(l)));
            let from = own.unwrap_or(home) + 1;
            for i in from..=last {
                let Some(l) = self.frames[i].lam else { continue };
                let list = self.out.captures.entry(l).or_default();
                if !list.contains(&v) {
                    list.push(v);
                }
            }
            match own {
                Some(o) if from <= last => {
                    self.out.alias.extend(self.frames[o].lam);
                }
                None => {
                    let at = (self.seq, self.frames[home].loops.clone());
                    self.out.vars[v.ix()].captures.push(at);
                }
                _ => {}
            }
        }
        let u = &mut self.out.vars[v.ix()];
        if u.explicit {
            return;
        }
        let path = &self.frames[home].path;
        if !u.seen {
            u.seen = true;
            u.path = path.clone();
            return;
        }
        let same = u.path.iter().zip(path).take_while(|(a, b)| a.block == b.block).count();
        // Below the first difference in statements the blocks belong to different statements.
        let differ = u.path.iter().zip(path).position(|(a, b)| a.block == b.block && a.stmt != b.stmt).map_or(same, |i| i + 1);
        u.path.truncate(same.min(differ));
    }

    fn assigned(&mut self, place: &'t TExpr) {
        if let Some(v) = root_var(self.c, place) {
            self.seq += 1;
            let home = self.frame_of(v);
            if home + 1 < self.frames.len() {
                self.out.vars[v.ix()].inner_assign = true;
            }
            let at = (self.seq, self.frames[home].loops.clone());
            self.out.vars[v.ix()].assigns.push(at);
        }
    }

    fn declared(&mut self, v: VarId) {
        let depth = self.top().loops.len();
        let u = &mut self.out.vars[v.ix()];
        u.explicit = true;
        u.depth = depth;
    }

    fn block(&mut self, b: &'t TBlock) {
        let loops = self.top().loops.len();
        self.top().path.push(Step { block: b, stmt: 0, loops });
        for (i, s) in b.iter().enumerate() {
            self.top().path.last_mut().expect("just pushed").stmt = i;
            self.stmt(s);
        }
        self.top().path.pop();
    }

    fn in_loop(&mut self, f: impl FnOnce(&mut Self)) {
        self.loop_ids += 1;
        let id = self.loop_ids;
        self.top().loops.push(id);
        f(self);
        self.top().loops.pop();
    }

    fn stmt(&mut self, s: &'t TStmt) {
        match &s.kind {
            TS::Let(v, x) => {
                self.declared(*v);
                x.iter().for_each(|x| self.expr(x));
            }
            TS::Assign(p, x) | TS::OpAssign(p, _, x) | TS::StrAppend(p, x) => {
                self.expr(p);
                self.expr(x);
                self.assigned(p);
            }
            TS::ForRange { var, start, end, body, .. } => {
                self.expr(start);
                self.expr(end);
                self.in_loop(|w| {
                    w.declared(*var);
                    w.block(body);
                });
            }
            TS::Loop { cond, body, step } => self.in_loop(|w| {
                w.expr(cond);
                w.block(body);
                w.block(step);
            }),
            TS::Try { body, catches, finally } => {
                self.block(body);
                for c in catches {
                    c.var.iter().for_each(|v| self.declared(*v));
                    self.block(&c.body);
                }
                finally.iter().for_each(|b| self.block(b));
            }
            TS::If(c, a, b) => {
                self.expr(c);
                self.block(a);
                self.block(b);
            }
            TS::Block(b) => self.block(b),
            TS::Expr(e) | TS::Raise(e) | TS::Yield(e) => self.expr(e),
            TS::Return(e) => e.iter().for_each(|e| self.expr(e)),
            TS::Break | TS::Continue | TS::Pause => {}
        }
    }

    fn expr(&mut self, e: &'t TExpr) {
        match &e.kind {
            TK::Var(v) => self.used(*v),
            TK::Lambda(l) => {
                let lams = self.lams;
                let Some(b) = lams.get(l) else { return };
                for p in &self.c.lambdas[l.ix()].param_vars {
                    self.out.vars[p.ix()].explicit = true;
                }
                self.frames.push(WFrame { lam: Some(*l), path: vec![], loops: vec![] });
                self.c.lambdas[l.ix()].called_as.into_iter().for_each(|v| self.used(v));
                self.block(b);
                self.frames.pop();
            }
            TK::Block(ss, v) => {
                let loops = self.top().loops.len();
                self.top().path.push(Step { block: ss, stmt: 0, loops });
                for (i, s) in ss.iter().enumerate() {
                    self.top().path.last_mut().expect("just pushed").stmt = i;
                    self.stmt(s);
                }
                // The value belongs to the block; variables it uses are declared at the latest
                // before the end of the statements.
                self.top().path.last_mut().expect("just pushed").stmt = ss.len();
                self.expr(v);
                self.top().path.pop();
            }
            TK::Call(m, args) if self.changes.contains(m) => {
                args.iter().for_each(|a| self.expr(a));
                self.assigned(&args[0]);
            }
            _ => {
                let mut es = vec![];
                walk_expr(e, &mut |e| es.push(e), &mut |_| {});
                es.into_iter().for_each(|e| self.expr(e));
            }
        }
    }
}

/// `v` occurs in the expression, closures included.
pub fn mentions(e: &TExpr, v: VarId, captures: &HashMap<LamId, Vec<VarId>>) -> bool {
    let mut found = false;
    let hit = |x: &TExpr| match &x.kind {
        TK::Var(w) => *w == v,
        TK::Lambda(l) => captures.get(l).is_some_and(|c| c.contains(&v)),
        _ => false,
    };
    visit_expr(e, &mut |x| found |= hit(x), &mut |_| {});
    found
}

pub fn take_lambdas(c: &mut Checker) -> LamBodies {
    let mut out = HashMap::default();
    for (i, l) in c.lambdas.iter_mut().enumerate() {
        if let LamState::Done(b) = &mut l.state {
            out.insert(LamId(i as u32), Rc::new(std::mem::take(b)));
        }
    }
    out
}
