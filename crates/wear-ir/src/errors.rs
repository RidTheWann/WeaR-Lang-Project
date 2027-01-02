//! Which errors can leave a function or a block.
//!
//! What `raise x` raises is an object of the class of `x` or of a class below it, so `except C`
//! takes all of it when `C` is that class or one above. If `x` is a new object, or comes from a
//! function that returns one, its class is known exactly. An error can only be of a class of which the
//! program makes an object at all.

use crate::hir::*;
use crate::types::{ClassId, Type, TypeId};
use crate::verify::is_subclass;
use crate::walk::{self, Node};
use std::cell::RefCell;
use wear_syntax::map::{HashMap, HashSet};

/// One bit per error class. The last bit stands for all classes that have no bit of their own.
pub type Set = u128;
const REST: usize = 127;

enum Step {
    Raise(Set),
    /// Raises the error of an `except` again, or one of these.
    Again(LocalId, Set),
    Func(FuncId),
    Slot(SlotId),
    Closure,
    /// `if e is C: ... else: ...`, as in a handler for several classes.
    Test { var: LocalId, class: Set, then: Vec<Step>, other: Vec<Step> },
    Try { body: Vec<Step>, catches: Vec<(Set, Option<LocalId>, Vec<Step>)>, finally: Vec<Step> },
}

/// What is known about the variables of a function.
#[derive(Default)]
struct Known {
    changed: HashSet<LocalId>,
    /// What the other variables can be.
    values: HashMap<LocalId, Set>,
}

/// Functions that are used as values, so that any call of a value may be a call of them.
pub fn function_values(p: &Program) -> HashSet<FuncId> {
    let mut values = HashSet::default();
    for f in &p.funcs {
        walk::each_expr(Node::Block(&f.body), &mut |x| {
            if let ExprKind::FuncRef(f) | ExprKind::Closure { func: f, .. } = x.kind {
                values.insert(f);
            }
        });
    }
    values
}

pub struct Errors<'a> {
    p: &'a Program,
    classes: Vec<ClassId>,
    /// Errors that the program makes.
    made: Set,
    /// What the functions return, as far as somebody asked.
    results: RefCell<HashMap<FuncId, Set>>,
    pub funcs: Vec<Set>,
    pub slots: Vec<Set>,
    pub closures: Set,
}

impl<'a> Errors<'a> {
    pub fn new(p: &'a Program) -> Self {
        let classes = (0..p.classes.len()).map(|c| ClassId(c as u32)).filter(|c| is_subclass(p, *c, p.error_class)).collect();
        let mut e = Errors { p, classes, made: 0, results: RefCell::default(), funcs: vec![0; p.funcs.len()], slots: vec![0; p.slots.len()], closures: 0 };
        for f in &p.funcs {
            walk::each_expr(Node::Block(&f.body), &mut |x| {
                if let ExprKind::New(c) = x.kind {
                    e.made |= e.bit(c);
                }
            });
        }
        let values = function_values(p);
        let steps: Vec<Vec<Step>> = p.funcs.iter().map(|f| e.steps(&f.body)).collect();
        loop {
            let mut next: Vec<Set> = steps.iter().map(|s| e.leaving(s, &mut vec![])).collect();
            next.iter_mut().zip(&e.funcs).for_each(|(n, old)| *n |= old);
            for (s, slot) in e.slots.iter_mut().enumerate() {
                *slot = p.classes.iter().filter_map(|c| c.vtable[s]).fold(0, |all, f| all | next[f.0 as usize]);
            }
            e.closures = values.iter().fold(0, |all, f| all | next[f.0 as usize]);
            if next == e.funcs {
                return e;
            }
            e.funcs = next;
        }
    }

    fn bit(&self, c: ClassId) -> Set {
        self.classes.iter().position(|x| *x == c).map_or(0, |i| 1 << i.min(REST))
    }

    /// The class and everything below it.
    pub fn raised(&self, c: ClassId) -> Set {
        let below = self.classes.iter().enumerate().filter(|(_, x)| is_subclass(self.p, **x, c));
        below.fold(0, |all, (i, _)| all | 1 << i.min(REST))
    }

    /// What `except c` takes for sure.
    pub fn caught(&self, c: ClassId) -> Set {
        let all = self.raised(c);
        if c == self.p.error_class { all } else { all & !(1 << REST) }
    }

    /// The errors that can leave the block.
    pub fn block(&self, b: &[Stmt]) -> Set {
        self.leaving(&self.steps(b), &mut vec![])
    }

    pub fn names(&self, s: Set) -> Vec<&'a str> {
        let has = |i: usize| s & 1 << i.min(REST) != 0;
        self.classes.iter().enumerate().filter(|(i, _)| has(*i)).map(|(_, c)| &*self.p.classes[c.0 as usize].name).collect()
    }

    /// What the value can be, going back to where the object was made if that is easy to see.
    fn value(&self, e: &Expr, known: &Known) -> Set {
        match &e.kind {
            ExprKind::New(c) => return self.bit(*c),
            ExprKind::Upcast(a) | ExprKind::Block(_, a) => return self.value(a, known),
            ExprKind::Cond(_, a, b) => return self.value(a, known) | self.value(b, known),
            ExprKind::Call(f, _) => return self.result(*f),
            ExprKind::Local(l) => {
                if let (Some(s), false) = (known.values.get(l), known.changed.contains(l)) {
                    return *s;
                }
            }
            _ => {}
        }
        self.typed(e.ty)
    }

    fn typed(&self, t: TypeId) -> Set {
        match self.p.types.get(t) {
            Type::Class(c) => self.raised(*c) & self.made,
            _ => self.made,
        }
    }

    /// What a function returns.
    fn result(&self, f: FuncId) -> Set {
        if let Some(s) = self.results.borrow().get(&f) {
            return *s;
        }
        let func = &self.p.funcs[f.0 as usize];
        self.results.borrow_mut().insert(f, self.typed(func.ret)); // for recursive functions
        let known = self.known(&func.body);
        let mut all = 0;
        walk::each_stmt(Node::Block(&func.body), &mut |s| {
            if let StmtKind::Return(Some(e)) = &s.kind {
                all |= self.value(e, &known);
            }
        });
        self.results.borrow_mut().insert(f, all);
        all
    }

    fn known(&self, b: &[Stmt]) -> Known {
        let mut known = Known::default();
        walk::each_stmt(Node::Block(b), &mut |s| {
            if let StmtKind::Assign(Expr { kind: ExprKind::Local(l), .. }, _) = &s.kind {
                known.changed.insert(*l);
            }
        });
        walk::each_stmt(Node::Block(b), &mut |s| {
            if let StmtKind::Let(l, Some(v)) = &s.kind {
                if matches!(self.p.types.get(v.ty), Type::Class(_)) {
                    let set = self.value(v, &known);
                    known.values.insert(*l, set);
                }
            }
        });
        known
    }

    fn steps(&self, b: &[Stmt]) -> Vec<Step> {
        let known = self.known(b);
        let mut out = vec![];
        self.node(Node::Block(b), &known, &mut out);
        out
    }

    fn node(&self, n: Node, known: &Known, out: &mut Vec<Step>) {
        let b = match n {
            Node::Block(b) => b,
            Node::Expr(e) => {
                walk::expr_children(e, &mut |n| self.node(n, known, out));
                match &e.kind {
                    ExprKind::Call(f, _) => out.push(Step::Func(*f)),
                    ExprKind::CallVirtual(s, _) => out.push(Step::Slot(*s)),
                    ExprKind::CallClosure(..) => out.push(Step::Closure),
                    _ => {}
                }
                return;
            }
        };
        let list = |b: &[Stmt]| {
            let mut out = vec![];
            self.node(Node::Block(b), known, &mut out);
            out
        };
        for s in b {
            if let StmtKind::If(test, a, b) = &s.kind {
                if let Some((var, class)) = self.class_test(test) {
                    out.push(Step::Test { var, class, then: list(a), other: list(b) });
                    continue;
                }
            }
            if let StmtKind::Try { body, catches, finally } = &s.kind {
                let catches = catches.iter().map(|c| (self.caught(c.class), c.var, list(&c.body))).collect();
                out.push(Step::Try { body: list(body), catches, finally: finally.as_deref().map(list).unwrap_or_default() });
                continue;
            }
            walk::stmt_children(s, &mut |n| self.node(n, known, out));
            if let StmtKind::Raise(e) = &s.kind {
                out.push(self.raise(e, known));
            }
        }
    }

    /// `e is A or e is B`
    fn class_test(&self, e: &Expr) -> Option<(LocalId, Set)> {
        match &e.kind {
            ExprKind::IsInstance(x, c) => match x.kind {
                ExprKind::Local(l) => Some((l, self.caught(*c))),
                _ => None,
            },
            ExprKind::Or(a, b) => {
                let ((l, a), (m, b)) = (self.class_test(a)?, self.class_test(b)?);
                (l == m).then_some((l, a | b))
            }
            _ => None,
        }
    }

    fn raise(&self, e: &Expr, known: &Known) -> Step {
        let mut inner = e;
        while let ExprKind::Upcast(a) = &inner.kind {
            inner = a;
        }
        let any = self.value(inner, known);
        match inner.kind {
            ExprKind::Local(l) if !known.changed.contains(&l) => Step::Again(l, any),
            _ => Step::Raise(any),
        }
    }

    /// `held` has what the variables of the `except` parts around the steps can hold.
    fn leaving(&self, steps: &[Step], held: &mut Vec<(LocalId, Set)>) -> Set {
        steps.iter().fold(0, |all, s| {
            all | match s {
                Step::Raise(any) => *any,
                Step::Again(l, any) => held.iter().rfind(|h| h.0 == *l).map_or(*any, |h| h.1),
                Step::Func(f) => self.funcs[f.0 as usize],
                Step::Slot(s) => self.slots[s.0 as usize],
                Step::Closure => self.closures,
                Step::Test { var, class, then, other } => {
                    let Some(i) = held.iter().rposition(|h| h.0 == *var) else {
                        return all | self.leaving(then, held) | self.leaving(other, held);
                    };
                    let whole = held[i].1;
                    let mut out = 0;
                    for (part, steps) in [(whole & class, then), (whole & !class, other)] {
                        if part != 0 {
                            held[i].1 = part;
                            out |= self.leaving(steps, held);
                        }
                    }
                    held[i].1 = whole;
                    out
                }
                Step::Try { body, catches, finally } => {
                    let mut left = self.leaving(body, held);
                    let mut out = self.leaving(finally, held);
                    for (caught, var, body) in catches {
                        let taken = left & caught;
                        left &= !caught;
                        if taken != 0 {
                            let before = held.len();
                            held.extend(var.map(|v| (v, taken)));
                            out |= self.leaving(body, held);
                            held.truncate(before);
                        }
                    }
                    out | left
                }
            }
        })
    }
}
