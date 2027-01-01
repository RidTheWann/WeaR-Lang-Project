//! `__init__` may call other methods before every field has a value: `self.reset()` gives fields
//! their first value, and `self.food = self.next_food()` works as long as `next_food` does not read
//! `food`. This finds out what a method reads and what it assigns for certain.

use super::calls::is_super;
use super::*;
use wear_syntax::ast::*;

/// Fields that a method needs to have a value, and fields that have one after it.
#[derive(Clone, Default)]
pub struct Needs {
    /// It uses the object for something else than its fields and methods.
    pub all: bool,
    pub reads: HashSet<Name>,
    pub gives: HashSet<Name>,
}

struct Walk<'b, 'a> {
    d: &'b Decls<'a>,
    class: DeclId,
    /// The class whose method is being looked at.
    owner: DeclId,
    active: Vec<(DeclId, Name)>,
    out: Needs,
    /// What has a value at each `return`.
    exits: Vec<HashSet<Name>>,
}

type State = Option<HashSet<Name>>;

impl<'a> Checker<'a> {
    /// A method of the object under construction runs: `self.name()` in `__init__`, or
    /// `super().name()` with the class it is looked up in. The result: what has a value afterwards.
    pub(super) fn self_call(&mut self, from: Option<DeclId>, name: &str, span: Span) -> Vec<u32> {
        let Some(class) = self.cxr().init.as_ref().map(|i| i.class) else { return vec![] };
        let TyK::Nom(d, _) = self.t.get(class) else { return vec![] };
        let n = self.d.needs(d, from, &name.into(), &mut vec![]);
        let fields = self.fields(class);
        let mut missing = self.unassigned_fields();
        if !n.all {
            missing.retain(|i| n.reads.contains(&fields[*i as usize].0));
        }
        if let Some(i) = &mut self.cx().init {
            i.leaks = true;
            i.escapes.push((span, missing, (!n.all && name != "__init__").then(|| name.into())));
        }
        fields.iter().enumerate().filter(|f| n.gives.contains(&f.1 .0)).map(|f| f.0 as u32).collect()
    }
}

impl<'a> Decls<'a> {
    /// All the methods that `self.name()` may be: the one of the class and those of its subclasses.
    fn needs(&self, class: DeclId, from: Option<DeclId>, name: &Name, active: &mut Vec<(DeclId, Name)>) -> Needs {
        let mut found: Vec<(DeclId, FnId)> = vec![];
        let mut classes = vec![from.unwrap_or(class)];
        while let Some(c) = classes.pop() {
            if let Some((owner, fs)) = self.find_method(c, name) {
                for f in fs {
                    if !found.contains(&(owner, *f)) {
                        found.push((owner, *f));
                    }
                }
            }
            if from.is_none() {
                classes.extend(&self.ty(c).children);
            }
        }
        let mut all: Option<Needs> = None;
        for (owner, f) in found {
            let key = (owner, name.clone());
            // What a recursive call reads is found by the outer one.
            if active.contains(&key) {
                continue;
            }
            active.push(key);
            let mut w = Walk { d: self, class, owner, active: std::mem::take(active), out: Needs::default(), exits: vec![] };
            let end = w.block(&self.func(f).def.body, Some(HashSet::new()));
            let gives = std::mem::take(&mut w.exits).into_iter().map(Some).fold(end, join);
            w.out.gives = gives.unwrap_or_default();
            *active = w.active;
            active.pop();
            all = Some(match all {
                None => w.out,
                Some(a) => Needs {
                    all: a.all || w.out.all,
                    reads: a.reads.union(&w.out.reads).cloned().collect(),
                    gives: a.gives.intersection(&w.out.gives).cloned().collect(),
                },
            });
        }
        all.unwrap_or_default()
    }

    pub fn is_method(&self, class: DeclId, name: &str) -> bool {
        self.find_method(class, name).is_some() || self.own_method(class, name).is_some()
    }
}

/// What holds on both ways. `None`: this way does not go on.
fn join(a: State, b: State) -> State {
    match (a, b) {
        (Some(a), Some(b)) => Some(a.intersection(&b).cloned().collect()),
        (a, b) => a.or(b),
    }
}

fn is_self(e: &Expr) -> bool {
    matches!(&e.kind, ExprKind::Name(n) if &**n == "self")
}

impl Walk<'_, '_> {
    fn block(&mut self, b: &[Stmt], mut s: State) -> State {
        for x in b {
            let Some(now) = s else { return None };
            s = self.stmt(x, now);
        }
        s
    }

    fn stmt(&mut self, x: &Stmt, mut s: HashSet<Name>) -> State {
        match &x.kind {
            StmtKind::Expr(e) => {
                self.top(e, &mut s);
            }
            StmtKind::Assign { targets, value } => {
                self.top(value, &mut s);
                targets.iter().for_each(|t| self.target(t, &mut s));
            }
            StmtKind::Decl { target, value, .. } => {
                if let Some(v) = value {
                    self.top(v, &mut s);
                    self.target(target, &mut s);
                }
            }
            StmtKind::If { branches, orelse } => {
                let mut end = None;
                for (cond, b) in branches {
                    self.expr(cond, &s);
                    let e = self.block(b, Some(s.clone()));
                    end = join(end, e);
                }
                let last = match orelse {
                    Some(b) => self.block(b, Some(s)),
                    None => Some(s),
                };
                return join(end, last);
            }
            StmtKind::Try { body, handlers, orelse, finally } => {
                let mut end = self.block(body, Some(s.clone()));
                if let Some(b) = orelse {
                    end = self.block(b, end);
                }
                for h in handlers {
                    let e = self.block(&h.body, Some(s.clone()));
                    end = join(end, e);
                }
                if let Some(b) = finally {
                    let f = self.block(b, Some(s));
                    end = match (end, f) {
                        (Some(a), Some(b)) => Some(a.union(&b).cloned().collect()),
                        _ => None,
                    };
                }
                return end;
            }
            StmtKind::Return(e) => {
                if let Some(e) = e {
                    self.top(e, &mut s);
                }
                self.exits.push(s);
                return None;
            }
            StmtKind::Func(f) => {
                let (exits, end) = (std::mem::take(&mut self.exits), Some(s.clone()));
                self.block(&f.body, end);
                self.exits = exits;
            }
            _ => {
                scan::stmt_exprs(x).into_iter().for_each(|e| self.expr(e, &s));
                for b in scan::child_blocks(x) {
                    self.block(b, Some(s.clone()));
                }
                if matches!(x.kind, StmtKind::Raise(..) | StmtKind::Break | StmtKind::Continue) {
                    return None;
                }
            }
        }
        Some(s)
    }

    /// An expression that surely runs: a method it calls directly may assign fields.
    fn top(&mut self, e: &Expr, s: &mut HashSet<Name>) {
        if let Some(gives) = self.call(e, s) {
            s.extend(gives);
        } else {
            self.expr(e, s);
        }
    }

    fn target(&mut self, t: &Expr, s: &mut HashSet<Name>) {
        match &t.kind {
            ExprKind::Attr { obj, name, .. } if is_self(obj) => {
                let setter: Name = setter_name(&name.name).into();
                match self.d.is_method(self.class, &setter) {
                    true => s.extend(self.method(None, &setter, &s.clone())),
                    false => {
                        s.insert(name.name.clone());
                    }
                }
            }
            ExprKind::Tuple(ts) | ExprKind::List(ts) => ts.iter().for_each(|t| self.target(t, s)),
            ExprKind::Star(t) => self.target(t, s),
            _ => self.expr(t, s),
        }
    }

    fn method(&mut self, from: Option<DeclId>, name: &Name, s: &HashSet<Name>) -> HashSet<Name> {
        let n = self.d.needs(self.class, from, name, &mut self.active);
        self.out.all |= n.all;
        self.out.reads.extend(n.reads.into_iter().filter(|r| !s.contains(r)));
        n.gives
    }

    /// `self.m(...)` and `super().m(...)`: the fields that have a value afterwards.
    fn call(&mut self, e: &Expr, s: &HashSet<Name>) -> Option<HashSet<Name>> {
        let ExprKind::Call { callee, args } = &e.kind else { return None };
        let ExprKind::Attr { obj, name, .. } = &callee.kind else { return None };
        let from = if is_self(obj) {
            None
        } else if is_super(obj) {
            Some(self.d.ty(self.owner).base_decl?)
        } else {
            return None;
        };
        if !self.d.is_method(from.unwrap_or(self.class), &name.name) {
            return None;
        }
        args.iter().for_each(|a| self.expr(&a.value, s));
        Some(self.method(from, &name.name, s))
    }

    fn expr(&mut self, e: &Expr, s: &HashSet<Name>) {
        if self.call(e, s).is_some() {
            return;
        }
        match &e.kind {
            ExprKind::Attr { obj, name, .. } if is_self(obj) => {
                match self.d.find_method(self.class, &name.name).map(|(_, fs)| fs[0]) {
                    Some(f) if self.d.func(f).marks.getter => {
                        self.method(None, &name.name, s);
                    }
                    Some(_) => self.out.all = true,
                    None if !s.contains(&name.name) => {
                        self.out.reads.insert(name.name.clone());
                    }
                    None => {}
                }
            }
            ExprKind::Name(n) if &**n == "self" => self.out.all = true,
            ExprKind::Call { .. } if is_super(e) => self.out.all = true,
            ExprKind::Lambda { body: LambdaBody::Block(b), .. } => {
                let exits = std::mem::take(&mut self.exits);
                self.block(b, Some(s.clone()));
                self.exits = exits;
            }
            _ => scan::each_child(e, &mut |c| self.expr(c, s)),
        }
    }
}
