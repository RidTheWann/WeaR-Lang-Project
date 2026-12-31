//! `rec = {"id": 5, "tags": tags}` and later `tags.append("x")`: in Python `rec` sees the new tag. A value of any kind is
//! made from a list of texts by copying it, so these places need to be known: there `tags` holds values of any kind from
//! the start (`Checker::shares`).

use crate::scan::{self, Name};
use std::collections::{HashMap, HashSet};
use wear_syntax::ast::*;
use wear_syntax::source::Span;

/// Methods that change a list or a dict.
const CHANGES: &[&str] = &["append", "extend", "insert", "remove", "pop", "clear", "sort", "reverse", "update", "setdefault", "popitem", "add", "discard"];

enum What {
    /// The variable is mentioned; true if its value may be kept there: not in `json.dumps(tags)` or `tags == other`.
    Used(Span, bool),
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

/// Functions that only look at what they get.
const LOOKS: &[&str] = &["dumps", "dump", "print", "pprint", "pformat", "str", "repr", "len", "isinstance", "type", "bool"];

/// Where a value goes.
#[derive(Clone, Copy, PartialEq)]
enum Kept {
    No,
    /// Into a variable, to a function or to the caller.
    Yes,
    /// Into a field or into a list or dict: `self.meta = {"items": self.items}`.
    Far,
}

#[derive(Default)]
struct Order {
    events: HashMap<Name, Vec<Event>>,
    now: usize,
    blocks: Vec<usize>,
    made: usize,
    /// Variables that a lambda changes.
    inner: HashSet<Name>,
    /// Fields that are put into other values, and the places.
    fields: Vec<(Name, Span)>,
    /// Fields whose value is changed: `self.items.append(x)`.
    changed_fields: HashSet<Name>,
}

/// The places where a variable or a field is used whose value is changed afterwards, through this name or a second one.
pub fn changed_later<'a>(modules: impl Iterator<Item = &'a Block>) -> HashSet<Span> {
    let mut found = HashSet::new();
    let (mut fields, mut changed) = (vec![], HashSet::new());
    for m in modules {
        function(m, &mut found, &mut |o| {
            fields.append(&mut o.fields);
            changed.extend(o.changed_fields.drain());
        });
    }
    found.extend(fields.into_iter().filter(|f| changed.contains(&f.0)).map(|f| f.1));
    found
}

/// The variables of the surrounding functions that the functions in `body` change.
fn changed_inside(body: &Block) -> HashSet<Name> {
    let mut all = HashSet::new();
    each_inner(body, &mut |params, b| {
        let mut o = Order::default();
        o.block(b);
        let free = scan::free_names(params, b);
        let changed = o.events.into_iter().filter(|(_, events)| events.iter().any(|e| matches!(e.what, What::Changed))).map(|e| e.0);
        all.extend(changed.chain(o.inner).chain(changed_inside(b)).filter(|n| free.contains(n)));
    });
    all
}

fn function(body: &Block, found: &mut HashSet<Span>, fields: &mut dyn FnMut(&mut Order)) {
    let mut o = Order::default();
    o.block(body);
    fields(&mut o);
    let mut inner = changed_inside(body);
    inner.extend(o.inner.drain());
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
                What::Used(span, true) if inner.contains(name) || changed(events, e.at, &e.blocks).is_some() => _ = found.insert(*span),
                What::Also(other, span) => {
                    let Some(at) = o.events.get(other).and_then(|o| changed(o, e.at + 1, &e.blocks)) else { continue };
                    if events.iter().any(|e| e.at > at && matches!(e.what, What::Used(..))) && name != other {
                        found.insert(*span);
                    }
                }
                _ => {}
            }
        }
    }
    each_inner(body, &mut |_, b| function(b, found, fields));
}

/// Calls `f` for the bodies of the functions, methods and lambdas in a block.
fn each_inner(b: &Block, f: &mut dyn FnMut(&[Param], &Block)) {
    fn expr(e: &Expr, f: &mut dyn FnMut(&[Param], &Block)) {
        if let ExprKind::Lambda { body: LambdaBody::Block(b), params } = &e.kind {
            f(params, b);
        }
        scan::each_child(e, &mut |e| expr(e, f));
    }
    for s in b {
        match &s.kind {
            StmtKind::Func(d) => f(&d.params, &d.body),
            StmtKind::Class(c) => c.methods.iter().for_each(|m| f(&m.params, &m.body)),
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
                self.expr(value, if matches!(target.kind, ExprKind::Name(_)) { Kept::Yes } else { Kept::Far });
                self.expr(target, Kept::No);
                self.changed(target);
            }
            StmtKind::Del(e) => {
                self.expr(e, Kept::No);
                if let ExprKind::Index { obj, .. } | ExprKind::Slice { obj, .. } = &e.kind {
                    self.changed(obj);
                }
            }
            // What the second round does comes after what the first one does.
            StmtKind::For { target, iter, body, orelse } => {
                self.expr(iter, Kept::Yes);
                for _ in 0..2 {
                    self.set(target);
                    self.block(body);
                }
                orelse.iter().for_each(|b| self.block(b));
            }
            StmtKind::While { cond, body, orelse } => {
                for _ in 0..2 {
                    self.expr(cond, Kept::Yes);
                    self.block(body);
                }
                orelse.iter().for_each(|b| self.block(b));
            }
            _ => {
                scan::stmt_exprs(s).into_iter().for_each(|e| self.expr(e, Kept::Yes));
                scan::child_blocks(s).into_iter().for_each(|b| self.block(b));
            }
        }
    }

    fn assign(&mut self, targets: Vec<&Expr>, value: &Expr) {
        self.expr(value, if targets.iter().all(|t| matches!(t.kind, ExprKind::Name(_))) { Kept::Yes } else { Kept::Far });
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
                self.expr(t, Kept::No);
                self.changed(obj);
            }
            _ => self.expr(t, Kept::No),
        }
    }

    /// `xs`, `xs[0]`: the variable whose value changes.
    fn changed(&mut self, e: &Expr) {
        match &e.kind {
            ExprKind::Name(n) => self.note(n, What::Changed),
            ExprKind::Attr { name, .. } => _ = self.changed_fields.insert(name.name.clone()),
            ExprKind::Index { obj, .. } | ExprKind::Slice { obj, .. } => self.changed(obj),
            _ => {}
        }
    }

    fn expr(&mut self, e: &Expr, kept: Kept) {
        match &e.kind {
            ExprKind::Name(n) => self.note(n, What::Used(e.span, kept != Kept::No)),
            ExprKind::Attr { obj, name, .. } => {
                if kept == Kept::Far {
                    self.fields.push((name.name.clone(), e.span));
                }
                self.expr(obj, Kept::No);
            }
            ExprKind::Call { callee, args } => {
                self.expr(callee, Kept::No);
                let (list, name) = match &callee.kind {
                    ExprKind::Attr { obj, name, .. } => (Some(obj), &name.name),
                    ExprKind::Name(n) => (None, n),
                    _ => return args.iter().for_each(|a| self.expr(&a.value, Kept::Yes)),
                };
                let list = list.filter(|_| CHANGES.contains(&&**name));
                let kept = match list {
                    Some(_) => Kept::Far,
                    None if LOOKS.contains(&&**name) => Kept::No,
                    None => Kept::Yes,
                };
                args.iter().for_each(|a| self.expr(&a.value, kept));
                if let Some(list) = list {
                    self.changed(list);
                }
            }
            ExprKind::Lambda { .. } => {
                let start = self.now;
                scan::each_child(e, &mut |e| self.expr(e, Kept::Yes));
                let changed = |events: &[Event]| events.iter().any(|e| e.at > start && matches!(e.what, What::Changed));
                self.inner.extend(self.events.iter().filter(|e| changed(e.1)).map(|e| e.0.clone()));
            }
            _ => {
                let looks = matches!(
                    e.kind,
                    ExprKind::Compare(..) | ExprKind::Not(_) | ExprKind::Index { .. } | ExprKind::Slice { .. } | ExprKind::FString(_)
                );
                scan::each_child(e, &mut |e| self.expr(e, if looks { Kept::No } else { kept }));
            }
        }
    }
}
