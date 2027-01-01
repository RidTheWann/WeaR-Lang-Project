//! Where hidden variables end.
//!
//! In `a, b = pair()` the compiler keeps the pair in a variable that the program does not know. It is
//! released after the last statement that uses it and not with the block, or the old `a` would live
//! on after another value was assigned to it.

use crate::walk::{self, Node};
use std::collections::HashMap;
use wear_ir::*;

#[derive(Default)]
pub struct Ends {
    after: HashMap<*const Stmt, Vec<LocalId>>,
}

impl Ends {
    pub fn after(&self, s: &Stmt) -> Vec<LocalId> {
        self.after.get(&(s as *const Stmt)).cloned().unwrap_or_default()
    }
}

struct Finder<'a> {
    f: &'a Func,
    /// The current statement of every open block; None in the value of a block expression.
    path: Vec<Option<&'a Stmt>>,
    /// The number of blocks around the declaration, and the last statement of its block that uses it.
    found: HashMap<LocalId, (usize, Option<&'a Stmt>)>,
}

pub fn ends(f: &Func) -> Ends {
    if !f.locals.iter().any(|l| l.hidden) {
        return Ends::default();
    }
    let mut finder = Finder { f, path: vec![], found: HashMap::new() };
    finder.block(&f.body);
    let mut found: Vec<_> = finder.found.into_iter().filter_map(|(l, (_, s))| Some((l, s?))).collect();
    found.sort_by_key(|(l, _)| std::cmp::Reverse(l.0));
    let mut after: HashMap<*const Stmt, Vec<LocalId>> = HashMap::new();
    for (l, s) in found {
        after.entry(s).or_default().push(l);
    }
    Ends { after }
}

impl<'a> Finder<'a> {
    fn block(&mut self, b: &'a [Stmt]) {
        self.path.push(None);
        for s in b {
            *self.path.last_mut().unwrap() = Some(s);
            walk::stmt_children(s, &mut |n| self.node(n));
            if let StmtKind::Let(l, _) = &s.kind {
                if self.f.locals[l.0 as usize].hidden {
                    self.found.insert(*l, (self.path.len(), Some(s)));
                }
            }
        }
        self.path.pop();
    }

    fn node(&mut self, n: Node<'a>) {
        let e = match n {
            Node::Block(b) => return self.block(b),
            Node::Expr(e) => e,
        };
        match &e.kind {
            ExprKind::Local(l) => self.used(*l),
            ExprKind::Closure { captures, .. } => captures.iter().for_each(|l| self.used(*l)),
            ExprKind::Block(b, value) => {
                self.block(b);
                self.path.push(None);
                self.node(Node::Expr(value));
                self.path.pop();
            }
            _ => walk::expr_children(e, &mut |n| self.node(n)),
        }
    }

    fn used(&mut self, l: LocalId) {
        if let Some((depth, last)) = self.found.get_mut(&l) {
            *last = self.path[*depth - 1];
        }
    }
}
