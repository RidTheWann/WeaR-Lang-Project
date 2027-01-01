//! `player = {"name": "Ann", "inv": inv}` and later `player["inv"]["potion"] -= 1`: `inv` changes, too, although its name
//! is not there. Under which key a variable is put into a list or dict, and which keys lead to a value that changes.
//! The checker compares the two (`Checker::unshared`), because only it knows which values are of any kind.

use crate::scan::Name;
use std::collections::HashMap;
use wear_syntax::ast::*;

/// A step from a container to a value in it.
#[derive(Clone, PartialEq, Debug)]
pub enum Key {
    /// `player["inv"]`
    Text(Name),
    /// `rows[0]`, `rows.append(row)`
    Item,
    /// `d[k]`, or a value that may come from anywhere.
    Any,
}

impl Key {
    /// The value under this key may be the one that was put under `place`.
    pub fn may_be(&self, place: &Key) -> bool {
        match (self, place) {
            (Key::Any, _) | (_, Key::Any) => true,
            (a, b) => a == b,
        }
    }

    pub fn of(index: &Expr) -> Key {
        match &index.kind {
            ExprKind::Str(s) => Key::Text((**s).into()),
            ExprKind::Int(_) => Key::Item,
            ExprKind::Unary(UnOp::Neg, n) if matches!(n.kind, ExprKind::Int(_)) => Key::Item,
            _ => Key::Any,
        }
    }
}

/// Functions and methods whose result is not in a container of the program.
const FRESH: &[&str] = &[
    "loads", "load", "json", "parse", "dict", "list", "set", "tuple", "sorted", "reversed", "copy", "deepcopy", "split", "range", "len", "str", "int", "float",
    "input", "open", "read", "sum", "abs", "round", "daftar", "kamus",
];

/// Where the values of the variables of a function come from: the keys that led to them.
#[derive(Default)]
pub struct Ways {
    from: HashMap<Name, Vec<Key>>,
}

impl Ways {
    /// `name = value`
    pub fn assign(&mut self, name: &Name, value: &Expr) {
        let keys = self.to(value);
        self.add(name, keys);
    }

    /// `for name in values`, `a, name = ...`, a parameter
    pub fn unknown(&mut self, name: &Name) {
        self.add(name, vec![Key::Any]);
    }

    fn add(&mut self, name: &Name, keys: Vec<Key>) {
        let all = self.from.entry(name.clone()).or_default();
        for k in keys {
            if !all.contains(&k) {
                all.push(k);
            }
        }
    }

    /// The key under which the value of `e` is in its container: that of `state["rows"][0]` is `Item`.
    pub fn last(&self, e: &Expr) -> Vec<Key> {
        match &e.kind {
            ExprKind::Index { index, .. } => vec![Key::of(index)],
            _ => self.to(e),
        }
    }

    /// The keys on the way to the value of `e`; none if it is not in a container.
    pub fn to(&self, e: &Expr) -> Vec<Key> {
        let any = vec![Key::Any];
        let both = |a: &Expr, b: &Expr| [self.to(a), self.to(b)].concat();
        match &e.kind {
            ExprKind::Name(n) => self.from.get(n).cloned().unwrap_or(any),
            ExprKind::Index { obj, index } => [self.to(obj), vec![Key::of(index)]].concat(),
            ExprKind::Slice { obj, .. } | ExprKind::Unwrap(obj) => self.to(obj),
            ExprKind::Cond { then: a, other: b, .. } | ExprKind::Or(a, b) | ExprKind::And(a, b) | ExprKind::Coalesce(a, b) => both(a, b),
            ExprKind::Call { callee, args } => match (&callee.kind, &args[..]) {
                (ExprKind::Attr { obj, name, .. }, [key, ..]) if matches!(&*name.name, "get" | "setdefault" | "pop") => {
                    [self.to(obj), vec![Key::of(&key.value)]].concat()
                }
                (ExprKind::Attr { name, .. }, _) if FRESH.contains(&&*name.name) => vec![],
                (ExprKind::Name(n), _) if FRESH.contains(&&**n) => vec![],
                _ => any,
            },
            ExprKind::Attr { .. } | ExprKind::Walrus { .. } | ExprKind::Await(_) | ExprKind::Star(_) => any,
            _ => vec![],
        }
    }
}
