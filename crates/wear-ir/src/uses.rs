//! What the functions of a program mention. One walk over a body finds it, so that the steps that only need to know who
//! calls whom do not go through the whole program each time.

use crate::hir::*;
use crate::types::*;
use crate::walk::{self, Node};

/// Something in a body. The same can be there several times.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Use {
    Call(FuncId),
    /// The function as a value.
    Value(FuncId),
    Virtual(SlotId),
    /// A call of a function value.
    Closure,
    Extern(ExternId),
    Global(GlobalId),
    New(ClassId),
    /// The variable gets another value, or the struct in it is modified.
    Change(LocalId),
}

/// What the functions of a program mention, by their numbers.
pub struct Uses {
    /// The lists of all functions, and older ones that nothing refers to any more.
    all: Vec<Use>,
    bodies: Vec<Body>,
}

#[derive(Clone, Copy, Default)]
struct Body {
    start: u32,
    end: u32,
    tries: bool,
    raises: bool,
    blocks: bool,
}

impl Uses {
    pub fn new(p: &Program) -> Self {
        let mut uses = Uses { all: vec![], bodies: vec![Body::default(); p.funcs.len()] };
        (0..p.funcs.len()).for_each(|f| uses.update(p, f));
        uses
    }

    /// Has to be called when the body of the function has changed.
    pub fn update(&mut self, p: &Program, f: usize) {
        let start = self.all.len() as u32;
        let mut w = Walk { p, out: std::mem::take(&mut self.all), body: Body::default() };
        w.block(&p.funcs[f].body);
        self.bodies[f] = Body { start, end: w.out.len() as u32, ..w.body };
        self.all = w.out;
    }

    /// What the function mentions, in no particular order.
    pub fn of(&self, f: usize) -> &[Use] {
        let b = self.bodies[f];
        &self.all[b.start as usize..b.end as usize]
    }

    /// What all functions mention.
    pub fn all(&self) -> impl Iterator<Item = Use> + '_ {
        (0..self.bodies.len()).flat_map(|f| self.of(f)).copied()
    }

    /// Has a `try`.
    pub fn tries(&self, f: usize) -> bool {
        self.bodies[f].tries
    }

    /// Has a `raise`.
    pub fn raises(&self, f: usize) -> bool {
        self.bodies[f].raises
    }

    /// Has statements inside expressions.
    pub fn blocks(&self, f: usize) -> bool {
        self.bodies[f].blocks
    }

    /// What an expression or some statements mention.
    pub fn within(p: &Program, node: Node) -> Vec<Use> {
        let mut w = Walk { p, out: vec![], body: Body::default() };
        w.node(node);
        w.out
    }
}

/// The methods in every slot and the classes that have them, class by class. The tables of the classes have a place for
/// every slot, so to go through all of them for one slot is a lot of work in a program with many classes.
pub fn methods(p: &Program) -> Vec<Vec<(ClassId, FuncId)>> {
    let mut all = vec![vec![]; p.slots.len()];
    for (i, c) in p.classes.iter().enumerate() {
        for (methods, f) in all.iter_mut().zip(&c.vtable) {
            methods.extend(f.map(|f| (ClassId(i as u32), f)));
        }
    }
    all
}

struct Walk<'a> {
    p: &'a Program,
    out: Vec<Use>,
    body: Body,
}

impl Walk<'_> {
    fn node(&mut self, n: Node) {
        match n {
            Node::Expr(e) => self.expr(e),
            Node::Block(b) => self.block(b),
        }
    }

    fn block(&mut self, b: &[Stmt]) {
        for s in b {
            match &s.kind {
                StmtKind::Try { .. } => self.body.tries = true,
                StmtKind::Raise(_) => self.body.raises = true,
                StmtKind::Assign(place, _) | StmtKind::OpAssign(place, ..) | StmtKind::StrAppend(place, _) => self.change(place),
                _ => {}
            }
            walk::stmt_children(s, &mut |n| self.node(n));
        }
    }

    fn expr(&mut self, e: &Expr) {
        let found = match &e.kind {
            ExprKind::Int(_) | ExprKind::Str(_) | ExprKind::Local(_) => return,
            ExprKind::Call(f, args) => {
                if self.p.funcs[f.0 as usize].self_inout {
                    self.change(&args[0]);
                }
                Some(Use::Call(*f))
            }
            ExprKind::FuncRef(f) | ExprKind::Closure { func: f, .. } => Some(Use::Value(*f)),
            ExprKind::CallVirtual(s, _) => Some(Use::Virtual(*s)),
            ExprKind::CallClosure(..) => Some(Use::Closure),
            ExprKind::CallExtern(x, _) => Some(Use::Extern(*x)),
            ExprKind::Global(g) => Some(Use::Global(*g)),
            ExprKind::New(c) => Some(Use::New(*c)),
            ExprKind::Block(..) => {
                self.body.blocks = true;
                None
            }
            _ => None,
        };
        self.out.extend(found);
        walk::expr_children(e, &mut |n| self.node(n));
    }

    /// The variable that holds the place.
    fn change(&mut self, place: &Expr) {
        match &place.kind {
            ExprKind::Local(l) => self.out.push(Use::Change(*l)),
            ExprKind::Field(o, _) if matches!(self.p.types.get(o.ty), Type::Struct(_)) => self.change(o),
            _ => {}
        }
    }
}
