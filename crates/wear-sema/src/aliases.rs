//! `rec = {"id": 5, "tags": tags}` and later `tags.append("x")`: in Python `rec` sees the new tag. A value of any kind is
//! made from a list of texts by copying it, so these places need to be known: there `tags` holds values of any kind from
//! the start (`Checker::shares`).

use crate::scan::{self, Name};
use std::collections::{HashMap, HashSet};
use wear_syntax::ast::*;
use wear_syntax::source::Span;

/// Methods that change a list or a dict.
const CHANGES: &[&str] = &["append", "extend", "insert", "remove", "pop", "clear", "sort", "reverse", "update", "setdefault", "popitem"];

enum What {
    /// The variable is mentioned, and possibly handed on.
    Used(Span),
    /// Its value is changed.
    Changed,
    /// It gets another value.
    Set,
    /// `other = name`: from here on a change of `other` is one of `name`.
    Also(Name, Span),
}

/// What happens to a variable: when, inside which blocks.
struct Event {
    at: usize,
    blocks: Vec<usize>,
    what: What,
}

#[derive(Default)]
struct Order {
    events: HashMap<Name, Vec<Event>>,
    now: usize,
    blocks: Vec<usize>,
    made: usize,
}

/// The places where a variable is used whose value is changed afterwards, through this name or a second one.
pub fn changed_later(body: &Block) -> HashSet<Span> {
    let mut found = HashSet::new();
    function(body, &mut found);
    found
}

fn function(body: &Block, found: &mut HashSet<Span>) {
    let mut o = Order::default();
    o.block(body);
    for (name, events) in &o.events {
        // The first change after `at`, unless the variable surely gets another value before.
        let changed = |events: &[Event], at: usize, blocks: &[usize]| {
            let next = events.iter().filter(|e| e.at > at).find(|e| match e.what {
                What::Changed => true,
                What::Set => blocks.starts_with(&e.blocks),
                _ => false,
            });
            next.filter(|e| matches!(e.what, What::Changed)).map(|e| e.at)
        };
        for e in events {
            match &e.what {
                What::Used(span) if changed(events, e.at, &e.blocks).is_some() => _ = found.insert(*span),
                What::Also(other, span) => {
                    let Some(at) = o.events.get(other).and_then(|o| changed(o, e.at + 1, &e.blocks)) else { continue };
                    if events.iter().any(|e| e.at > at && matches!(e.what, What::Used(_))) && name != other {
                        found.insert(*span);
                    }
                }
                _ => {}
            }
        }
    }
    each_inner(body, &mut |b| function(b, found));
}

/// Calls `f` for the bodies of the functions, methods and lambdas in a block.
fn each_inner(b: &Block, f: &mut dyn FnMut(&Block)) {
    fn expr(e: &Expr, f: &mut dyn FnMut(&Block)) {
        if let ExprKind::Lambda { body: LambdaBody::Block(b), .. } = &e.kind {
            f(b);
        }
        scan::each_child(e, &mut |e| expr(e, f));
    }
    for s in b {
        match &s.kind {
            StmtKind::Func(d) => f(&d.body),
            StmtKind::Class(c) => c.methods.iter().for_each(|m| f(&m.body)),
            _ => {
                scan::stmt_exprs(s).into_iter().for_each(|e| expr(e, f));
                scan::child_blocks(s).into_iter().for_each(|b| each_inner(b, f));
            }
        }
    }
}

impl Order {
    fn note(&mut self, name: &Name, what: What) {
        self.now += 1;
        let event = Event { at: self.now, blocks: self.blocks.clone(), what };
        self.events.entry(name.clone()).or_default().push(event);
    }

    fn block(&mut self, b: &Block) {
        self.made += 1;
        self.blocks.push(self.made);
        b.iter().for_each(|s| self.stmt(s));
        self.blocks.pop();
    }

    fn stmt(&mut self, s: &Stmt) {
        match &s.kind {
            StmtKind::Assign { targets, value } => self.assign(targets.iter().collect(), value),
            StmtKind::Decl { target, value: Some(value), .. } => self.assign(vec![target], value),
            StmtKind::AugAssign { target, value, .. } => {
                self.expr(value);
                self.expr(target);
                self.changed(target);
            }
            StmtKind::Del(e) => {
                self.expr(e);
                if let ExprKind::Index { obj, .. } | ExprKind::Slice { obj, .. } = &e.kind {
                    self.changed(obj);
                }
            }
            // What the second round does comes after what the first one does.
            StmtKind::For { target, iter, body, orelse } => {
                self.expr(iter);
                for _ in 0..2 {
                    self.set(target);
                    self.block(body);
                }
                orelse.iter().for_each(|b| self.block(b));
            }
            StmtKind::While { cond, body, orelse } => {
                for _ in 0..2 {
                    self.expr(cond);
                    self.block(body);
                }
                orelse.iter().for_each(|b| self.block(b));
            }
            _ => {
                scan::stmt_exprs(s).into_iter().for_each(|e| self.expr(e));
                scan::child_blocks(s).into_iter().for_each(|b| self.block(b));
            }
        }
    }

    fn assign(&mut self, targets: Vec<&Expr>, value: &Expr) {
        self.expr(value);
        let names: Vec<&Name> = targets.iter().filter_map(|t| if let ExprKind::Name(n) = &t.kind { Some(n) } else { None }).collect();
        if let ExprKind::Name(n) = &value.kind {
            names.iter().for_each(|t| self.note(n, What::Also((*t).clone(), value.span)));
        }
        for t in targets {
            self.set(t);
        }
    }

    fn set(&mut self, t: &Expr) {
        match &t.kind {
            ExprKind::Name(n) => self.note(n, What::Set),
            ExprKind::Tuple(ts) | ExprKind::List(ts) => ts.iter().for_each(|t| self.set(t)),
            ExprKind::Star(t) => self.set(t),
            ExprKind::Index { obj, .. } | ExprKind::Slice { obj, .. } => {
                self.expr(t);
                self.changed(obj);
            }
            _ => self.expr(t),
        }
    }

    /// `xs`, `xs[0]`: the variable whose value changes.
    fn changed(&mut self, e: &Expr) {
        match &e.kind {
            ExprKind::Name(n) => self.note(n, What::Changed),
            ExprKind::Index { obj, .. } | ExprKind::Slice { obj, .. } => self.changed(obj),
            _ => {}
        }
    }

    fn expr(&mut self, e: &Expr) {
        if let ExprKind::Name(n) = &e.kind {
            self.note(n, What::Used(e.span));
        }
        scan::each_child(e, &mut |e| self.expr(e));
        if let ExprKind::Call { callee, .. } = &e.kind {
            if let ExprKind::Attr { obj, name, .. } = &callee.kind {
                if CHANGES.contains(&&*name.name) {
                    self.changed(obj);
                }
            }
        }
    }
}
