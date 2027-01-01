//! `rec = {"id": 5, "tags": tags}` and later `tags.append("x")`: in Python `rec` sees the new tag. A value of any kind is
//! made from a list of texts by copying it, so these places need to be known: there `tags` holds values of any kind from
//! the start (`Checker::shares`).

use crate::scan::{self, Name};
use crate::ways::{Key, Ways};
use std::collections::{HashMap, HashSet};
use wear_syntax::ast::*;
use wear_syntax::source::Span;

/// Methods that change a list or a dict.
pub const CHANGES: &[&str] = &["append", "extend", "insert", "remove", "pop", "clear", "sort", "reverse", "update", "setdefault", "popitem", "add", "discard"];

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

/// What the checker has to know about variables and fields that it puts into values of any kind.
#[derive(Default)]
pub struct Aliases {
    /// The places where a variable or a field is used whose value is changed afterwards, through this name or a second one.
    pub changed_later: HashSet<Span>,
    /// The places where one gets into a list or a dict and is used again afterwards, and the key it has there.
    pub placed: HashMap<Span, Key>,
    /// The same for a `{}` that is written there.
    pub empty: HashMap<Span, Key>,
    /// Values that are changed or compared with `is`, and the keys that lead to them, see `ways.rs`.
    pub ways: HashMap<Span, Vec<Key>>,
    /// Of these only the key that the value itself has.
    pub last: HashMap<Span, Vec<Key>>,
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
    /// The key under which the value that is looked at now gets into a list or dict, and what has got there.
    key: Option<Key>,
    placed: HashMap<Span, Key>,
    sources: Ways,
    ways: HashMap<Span, Vec<Key>>,
    last: HashMap<Span, Vec<Key>>,
    empty: HashMap<Span, Key>,
}

pub fn find<'a>(modules: impl Iterator<Item = &'a Block>) -> Aliases {
    let mut found = Aliases::default();
    let (mut fields, mut changed) = (vec![], HashSet::new());
    for m in modules {
        function(&[], m, &mut found, &mut |o| {
            fields.append(&mut o.fields);
            changed.extend(o.changed_fields.drain());
        });
    }
    found.changed_later.extend(fields.into_iter().filter(|f| changed.contains(&f.0)).map(|f| f.1));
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

/// The variables that functions in `body` mention without having them.
fn mentioned_inside(body: &Block) -> HashSet<Name> {
    let mut all = HashSet::new();
    each_inner(body, &mut |params, b| all.extend(scan::free_names(params, b)));
    all
}

fn function(params: &[Param], body: &Block, found: &mut Aliases, fields: &mut dyn FnMut(&mut Order)) {
    let mut o = Order::default();
    params.iter().for_each(|p| o.sources.unknown(&p.name.name));
    o.block(body);
    // Others see these: the caller, other functions.
    let mut seen = mentioned_inside(body);
    seen.extend(scan::free_names(params, body));
    seen.extend(params.iter().map(|p| p.name.name.clone()));
    o.keep_placed(&seen, found);
    fields(&mut o);
    found.ways.extend(o.ways.drain());
    found.last.extend(o.last.drain());
    found.empty.extend(o.empty.drain());
    // `if frozen: return tuple(xs)` and `return xs`: the caller has the list, too.
    let mut given = vec![];
    returned(body, &mut given);
    found.changed_later.extend(given.into_iter().filter(|r| params.iter().any(|p| p.name.name == r.0)).map(|r| r.1));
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
                What::Used(span, true) if inner.contains(name) || changed(events, e.at, &e.blocks).is_some() => _ = found.changed_later.insert(*span),
                What::Also(other, span) => {
                    let Some(at) = o.events.get(other).and_then(|o| changed(o, e.at + 1, &e.blocks)) else { continue };
                    let used = seen.contains(name) || events.iter().any(|e| e.at > at && matches!(e.what, What::Used(..)));
                    if used && name != other {
                        found.changed_later.insert(*span);
                    }
                }
                _ => {}
            }
        }
    }
    each_inner(body, &mut |params, b| function(params, b, found, fields));
}

/// The variables that a function gives back.
fn returned(b: &Block, out: &mut Vec<(Name, Span)>) {
    fn expr(e: &Expr, out: &mut Vec<(Name, Span)>) {
        match &e.kind {
            ExprKind::Name(n) => out.push((n.clone(), e.span)),
            ExprKind::Cond { then, other, .. } => [then, other].into_iter().for_each(|e| expr(e, out)),
            _ => {}
        }
    }
    for s in b {
        match &s.kind {
            StmtKind::Return(Some(e)) => expr(e, out),
            StmtKind::Func(_) | StmtKind::Class(_) => {}
            _ => scan::child_blocks(s).into_iter().for_each(|b| returned(b, out)),
        }
    }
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
    /// Those of `placed` whose variable or field is used again afterwards.
    fn keep_placed(&mut self, seen: &HashSet<Name>, found: &mut Aliases) {
        for (name, events) in &self.events {
            for e in events {
                let What::Used(span, _) = &e.what else { continue };
                let next = events.iter().filter(|n| n.at > e.at).find(|n| match n.what {
                    What::Used(..) | What::Changed => true,
                    What::Set => e.blocks.starts_with(&n.blocks),
                    What::Also(..) => false,
                });
                if !seen.contains(name) && next.is_none_or(|n| matches!(n.what, What::Set)) {
                    continue;
                }
                if let Some(key) = self.placed.get(span) {
                    found.placed.insert(*span, key.clone());
                }
            }
        }
        for (_, span) in &self.fields {
            if let Some(key) = self.placed.get(span) {
                found.placed.insert(*span, key.clone());
            }
        }
    }

    /// Looks at `e`, which gets into a list or dict under `key`.
    fn put(&mut self, e: &Expr, key: Key, kept: Kept) {
        let outer = self.key.replace(key);
        self.expr(e, kept);
        self.key = outer;
    }

    /// How often to go through the body of a loop: twice, but not in loops so deep that it would never end.
    fn rounds(&self) -> usize {
        if self.blocks.len() < 8 { 2 } else { 1 }
    }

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
                let mut names = vec![];
                scan::target_names(target, &mut names);
                names.iter().for_each(|n| self.sources.unknown(&n.0));
                for _ in 0..self.rounds() {
                    self.set(target);
                    self.block(body);
                }
                orelse.iter().for_each(|b| self.block(b));
            }
            StmtKind::While { cond, body, orelse } => {
                for _ in 0..self.rounds() {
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
        let kept = if targets.iter().all(|t| matches!(t.kind, ExprKind::Name(_))) { Kept::Yes } else { Kept::Far };
        let key = targets.iter().find_map(|t| if let ExprKind::Index { index, .. } = &t.kind { Some(Key::of(index)) } else { None });
        match key {
            Some(key) => self.put(value, key, kept),
            None => self.expr(value, kept),
        }
        for t in &targets {
            let mut all = vec![];
            scan::target_names(t, &mut all);
            match &t.kind {
                ExprKind::Name(n) => self.sources.assign(n, value),
                _ => all.iter().for_each(|n| self.sources.unknown(&n.0)),
            }
        }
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
        self.ways.insert(e.span, self.sources.to(e));
        self.last.insert(e.span, self.sources.last(e));
        match &e.kind {
            ExprKind::Name(n) => self.note(n, What::Changed),
            ExprKind::Attr { name, .. } => _ = self.changed_fields.insert(name.name.clone()),
            ExprKind::Index { obj, .. } | ExprKind::Slice { obj, .. } => self.changed(obj),
            _ => {}
        }
    }

    fn expr(&mut self, e: &Expr, kept: Kept) {
        match &e.kind {
            ExprKind::Name(n) => {
                if let Some(key) = self.key.clone().filter(|_| kept != Kept::No) {
                    self.placed.insert(e.span, key);
                }
                self.note(n, What::Used(e.span, kept != Kept::No))
            }
            ExprKind::Attr { obj, name, .. } => {
                if kept == Kept::Far {
                    self.fields.push((name.name.clone(), e.span));
                    if let Some(key) = self.key.clone() {
                        self.placed.insert(e.span, key);
                    }
                }
                self.expr(obj, Kept::No);
            }
            ExprKind::List(xs) | ExprKind::Tuple(xs) | ExprKind::Set(xs) => xs.iter().for_each(|x| self.put(x, Key::Item, kept)),
            ExprKind::Dict(items) => {
                if let (Some(key), true) = (&self.key, items.is_empty()) {
                    self.empty.insert(e.span, key.clone());
                }
                for (k, v) in items {
                    let Some(k) = k else {
                        self.expr(v, kept);
                        continue;
                    };
                    self.expr(k, Kept::No);
                    self.put(v, Key::of(k), kept);
                }
            }
            ExprKind::Call { callee, args } => {
                let key = self.key.take();
                self.expr(callee, Kept::No);
                let (list, name) = match &callee.kind {
                    ExprKind::Attr { obj, name, .. } => (Some(obj), &name.name),
                    ExprKind::Name(n) => (None, n),
                    _ => {
                        args.iter().for_each(|a| self.expr(&a.value, Kept::Yes));
                        self.key = key;
                        return;
                    }
                };
                // `return http.json(rows)` makes a text of it.
                let answer = &**name == "json" && list.is_some_and(|o| matches!(&o.kind, ExprKind::Name(m) if &**m == "http"));
                let list = list.filter(|_| CHANGES.contains(&&**name));
                let kept = match list {
                    Some(_) => Kept::Far,
                    None if answer || LOOKS.contains(&&**name) => Kept::No,
                    None => Kept::Yes,
                };
                for a in args {
                    match &a.name {
                        // `dict(name="Ann", inv=inv)`
                        Some(n) => self.put(&a.value, Key::Text(n.name.clone()), kept),
                        None if &**name == "setdefault" => self.put(&a.value, Key::of(&args[0].value), kept),
                        None if list.is_some() => self.put(&a.value, Key::Item, kept),
                        None => self.expr(&a.value, kept),
                    }
                }
                if let Some(list) = list {
                    self.changed(list);
                }
                self.key = key;
            }
            ExprKind::Lambda { .. } => {
                let start = self.now;
                scan::each_child(e, &mut |e| self.expr(e, Kept::Yes));
                let changed = |events: &[Event]| events.iter().any(|e| e.at > start && matches!(e.what, What::Changed));
                self.inner.extend(self.events.iter().filter(|e| changed(e.1)).map(|e| e.0.clone()));
            }
            ExprKind::Compare(a, rest) => {
                for x in std::iter::once(&**a).chain(rest.iter().map(|(_, b)| b)) {
                    if rest.iter().any(|(op, _)| matches!(op, CmpOp::Is | CmpOp::IsNot)) {
                        self.ways.insert(x.span, self.sources.to(x));
                    }
                    self.expr(x, Kept::No);
                }
            }
            _ => {
                let looks = matches!(
                    e.kind,
                    ExprKind::Not(_) | ExprKind::Index { .. } | ExprKind::Slice { .. } | ExprKind::FString(_)
                );
                scan::each_child(e, &mut |e| self.expr(e, if looks { Kept::No } else { kept }));
            }
        }
    }
}
