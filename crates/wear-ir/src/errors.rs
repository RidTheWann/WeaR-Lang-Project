//! Which errors can leave a function or a block.
//!
//! What `raise x` raises is an object of the class of `x` or of a class below it, so `except C`
//! takes all of it when `C` is that class or one above. If `x` is a new object, or comes from a
//! function that returns one, its class is known exactly. An error can only be of a class of which the
//! program makes an object at all.

use crate::hir::*;
use crate::types::{ClassId, Type, TypeId};
use crate::uses::{methods, Use, Uses};
use crate::verify::is_subclass;
use crate::walk::{self, Node};
use std::cell::RefCell;
use std::ops::Range;
use wear_syntax::map::{HashMap, HashSet};

/// One bit per error class. The last bit stands for all classes that have no bit of their own.
pub type Set = u128;
const REST: usize = 127;

/// What a function does that can raise an error. The order of the steps does not matter.
enum Step {
    /// The number of the `raise` in `Steps::raises`.
    Raise(u32),
    Func(FuncId),
    Slot(SlotId),
    Closure,
    Test(Box<Test>),
    Try(Box<Try>),
}

/// `if e is C: ... else: ...`, as in a handler for several classes.
struct Test {
    var: LocalId,
    class: Set,
    then: Vec<Step>,
    other: Vec<Step>,
}

struct Try {
    body: Vec<Step>,
    catches: Vec<(Set, Option<LocalId>, Vec<Step>)>,
    finally: Vec<Step>,
}

/// What `raise x` raises: the error of an `except` again, or one of these.
struct Raised {
    again: Option<LocalId>,
    any: Set,
}

/// What is known about the variables of a function.
#[derive(Default)]
struct Known {
    changed: HashSet<LocalId>,
    /// What the other variables can be.
    values: HashMap<LocalId, Set>,
}

/// Looks at everything once.
struct Walk<'e, 'a> {
    e: &'e Errors<'a>,
    steps: Vec<Step>,
    raises: Vec<&'a Expr>,
}

impl<'a> Walk<'_, 'a> {
    fn block(&mut self, b: &'a [Stmt]) {
        for s in b {
            match &s.kind {
                StmtKind::If(test, a, b) => match self.e.class_test(test) {
                    Some((var, class)) => {
                        let (then, other) = (self.inner(a), self.inner(b));
                        self.steps.push(Step::Test(Box::new(Test { var, class, then, other })));
                    }
                    None => walk::stmt_children(s, &mut |n| self.node(n)),
                },
                StmtKind::Try { body, catches, finally } => {
                    let catches = catches.iter().map(|c| (self.e.caught(c.class), c.var, self.inner(&c.body))).collect();
                    let (body, finally) = (self.inner(body), finally.as_deref().map(|b| self.inner(b)).unwrap_or_default());
                    self.steps.push(Step::Try(Box::new(Try { body, catches, finally })));
                }
                StmtKind::Raise(e) => {
                    self.expr(e);
                    self.steps.push(Step::Raise(self.raises.len() as u32));
                    self.raises.push(e);
                }
                _ => walk::stmt_children(s, &mut |n| self.node(n)),
            }
        }
    }

    /// The steps of a block alone.
    fn inner(&mut self, b: &'a [Stmt]) -> Vec<Step> {
        let outer = std::mem::take(&mut self.steps);
        self.block(b);
        std::mem::replace(&mut self.steps, outer)
    }

    fn node(&mut self, n: Node<'a>) {
        match n {
            Node::Expr(e) => self.expr(e),
            Node::Block(b) => self.block(b),
        }
    }

    fn expr(&mut self, e: &'a Expr) {
        match &e.kind {
            ExprKind::Local(_) | ExprKind::Int(_) | ExprKind::Str(_) | ExprKind::Global(_) => return,
            ExprKind::Call(f, _) => self.steps.push(Step::Func(*f)),
            ExprKind::CallVirtual(s, _) => self.steps.push(Step::Slot(*s)),
            ExprKind::CallClosure(..) => self.steps.push(Step::Closure),
            _ => {}
        }
        walk::expr_children(e, &mut |n| self.node(n));
    }
}

pub struct Errors<'a> {
    p: &'a Program,
    classes: Vec<ClassId>,
    /// The bit of every class of the program, 0 for those that are no errors.
    bits: Vec<Set>,
    /// The same with the bits of all classes below it.
    below: Vec<Set>,
    /// Errors that the program makes.
    made: Set,
    /// What the functions return, as far as somebody asked.
    results: RefCell<HashMap<FuncId, Set>>,
    pub funcs: Vec<Set>,
    pub slots: Vec<Set>,
    pub closures: Set,
}

/// How the errors that a function raises are found.
enum Way {
    /// It raises what the functions that it calls raise.
    Calls,
    /// It has a `raise` or a `try`: by these steps. `raises` is the number of its first `raise`.
    Steps { steps: Range<usize>, raises: usize },
}

impl<'a> Errors<'a> {
    /// `uses` has to be that of the program.
    pub fn new(p: &'a Program, uses: &Uses) -> Self {
        let classes: Vec<ClassId> = (0..p.classes.len()).map(|c| ClassId(c as u32)).filter(|c| is_subclass(p, *c, p.error_class)).collect();
        let mut bits = vec![0; p.classes.len()];
        let mut below = bits.clone();
        for (i, c) in classes.iter().enumerate() {
            let bit = 1 << i.min(REST);
            bits[c.0 as usize] = bit;
            std::iter::successors(Some(*c), |c| p.classes[c.0 as usize].base).for_each(|c| below[c.0 as usize] |= bit);
        }
        let mut made = 0;
        let mut values: HashSet<FuncId> = HashSet::default();
        // The functions that can raise something.
        let mut busy: Vec<(usize, Way)> = vec![];
        for f in 0..p.funcs.len() {
            let mut calls = false;
            for u in uses.of(f) {
                match u {
                    Use::Call(_) | Use::Virtual(_) | Use::Closure => calls = true,
                    Use::New(c) => made |= bits[c.0 as usize],
                    Use::Value(f) => {
                        values.insert(*f);
                    }
                    _ => {}
                }
            }
            if uses.raises(f) || uses.tries(f) {
                busy.push((f, Way::Steps { steps: 0..0, raises: 0 }));
            } else if calls {
                busy.push((f, Way::Calls));
            }
        }
        let mut e = Errors { p, classes, bits, below, made, results: RefCell::default(), funcs: vec![0; p.funcs.len()], slots: vec![0; p.slots.len()], closures: 0 };
        let mut w = e.walk();
        for (f, way) in &mut busy {
            if let Way::Steps { steps, raises } = way {
                (steps.start, *raises) = (w.steps.len(), w.raises.len());
                w.block(&p.funcs[*f].body);
                steps.end = w.steps.len();
            }
        }
        let Walk { steps, raises, .. } = w;
        let mut raised: Vec<Raised> = vec![];
        let mut end = raises.len();
        for (f, way) in busy.iter().rev() {
            let Way::Steps { raises: first, .. } = way else { continue };
            if *first < end {
                let known = e.known(&p.funcs[*f].body);
                raised.extend(raises[*first..end].iter().rev().map(|x| e.raise(x, &known)));
            }
            end = *first;
        }
        raised.reverse();
        let methods = methods(p);
        // From the last function to the first, as most of them stand in front of those that they call.
        loop {
            let (mut done, mut held) = (true, vec![]);
            for (f, way) in busy.iter().rev() {
                let left = match way {
                    Way::Calls => e.calls(uses.of(*f)),
                    Way::Steps { steps: range, .. } => e.leaving(&steps[range.clone()], &raised, &mut held),
                };
                let all = e.funcs[*f] | left;
                done &= all == e.funcs[*f];
                e.funcs[*f] = all;
            }
            if done {
                return e;
            }
            for (slot, methods) in e.slots.iter_mut().zip(&methods) {
                *slot = methods.iter().fold(0, |all, (_, f)| all | e.funcs[f.0 as usize]);
            }
            e.closures = values.iter().fold(0, |all, f| all | e.funcs[f.0 as usize]);
        }
    }

    fn walk(&self) -> Walk<'_, 'a> {
        Walk { e: self, steps: vec![], raises: vec![] }
    }

    /// What the functions that these call raise.
    fn calls(&self, uses: &[Use]) -> Set {
        uses.iter().fold(0, |all, u| {
            all | match u {
                Use::Call(f) => self.funcs[f.0 as usize],
                Use::Virtual(s) => self.slots[s.0 as usize],
                Use::Closure => self.closures,
                _ => 0,
            }
        })
    }

    fn bit(&self, c: ClassId) -> Set {
        self.bits[c.0 as usize]
    }

    /// The class and everything below it.
    pub fn raised(&self, c: ClassId) -> Set {
        self.below[c.0 as usize]
    }

    /// What `except c` takes for sure.
    pub fn caught(&self, c: ClassId) -> Set {
        let all = self.raised(c);
        if c == self.p.error_class { all } else { all & !(1 << REST) }
    }

    /// The errors that can leave the block.
    pub fn block(&self, b: &'a [Stmt]) -> Set {
        let mut w = self.walk();
        w.block(b);
        let known = if w.raises.is_empty() { Known::default() } else { self.known(b) };
        let raised: Vec<Raised> = w.raises.iter().map(|e| self.raise(e, &known)).collect();
        self.leaving(&w.steps, &raised, &mut vec![])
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

    fn raise(&self, e: &Expr, known: &Known) -> Raised {
        let mut inner = e;
        while let ExprKind::Upcast(a) = &inner.kind {
            inner = a;
        }
        let again = match inner.kind {
            ExprKind::Local(l) if !known.changed.contains(&l) => Some(l),
            _ => None,
        };
        Raised { again, any: self.value(inner, known) }
    }

    /// `held` has what the variables of the `except` parts around the steps can hold.
    fn leaving(&self, steps: &[Step], raised: &[Raised], held: &mut Vec<(LocalId, Set)>) -> Set {
        steps.iter().fold(0, |all, s| {
            all | match s {
                Step::Raise(i) => {
                    let r = &raised[*i as usize];
                    r.again.and_then(|l| held.iter().rfind(|h| h.0 == l)).map_or(r.any, |h| h.1)
                }
                Step::Func(f) => self.funcs[f.0 as usize],
                Step::Slot(s) => self.slots[s.0 as usize],
                Step::Closure => self.closures,
                Step::Test(t) => {
                    let Some(i) = held.iter().rposition(|h| h.0 == t.var) else {
                        return all | self.leaving(&t.then, raised, held) | self.leaving(&t.other, raised, held);
                    };
                    let whole = held[i].1;
                    let mut out = 0;
                    for (part, steps) in [(whole & t.class, &t.then), (whole & !t.class, &t.other)] {
                        if part != 0 {
                            held[i].1 = part;
                            out |= self.leaving(steps, raised, held);
                        }
                    }
                    held[i].1 = whole;
                    out
                }
                Step::Try(t) => {
                    let mut left = self.leaving(&t.body, raised, held);
                    let mut out = self.leaving(&t.finally, raised, held);
                    for (caught, var, body) in &t.catches {
                        let taken = left & caught;
                        left &= !caught;
                        if taken != 0 {
                            let before = held.len();
                            held.extend(var.map(|v| (v, taken)));
                            out |= self.leaving(body, raised, held);
                            held.truncate(before);
                        }
                    }
                    out | left
                }
            }
        })
    }
}
