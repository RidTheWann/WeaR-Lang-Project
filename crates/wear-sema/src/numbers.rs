//! `return int(text)` in one branch and `return float(text)` in the other: whoever writes this wants to see `5` and `2.5`.
//! Places that get an int and a float are for floats, because that is fast and nearly always meant. But where the program
//! makes an int on purpose, with `int(x)` or `round(x)`, next to a float, the place keeps both, as a value of any kind.
//!
//! ```text
//! return float(s) if "." in s else int(s)        v = float(s)                    if x == int(x): return int(x)
//!                                                if v.is_integer(): v = int(v)   return x
//! ```
//!
//! The values that meet in such a place are a group. In the first two cases it is sure from the text that it has both; in
//! the last one only if `x` turns out to be a float, which the checker finds out.

use crate::scan::{self, Name};
use wear_syntax::map::{HashMap, HashSet};
use wear_syntax::ast::*;
use wear_syntax::marks::{Mark, Marks};
use wear_syntax::source::Span;

#[derive(Default)]
pub struct Numbers {
    /// The values of each group.
    pub members: HashMap<Span, u32>,
    pub sure: HashSet<u32>,
    count: u32,
}

enum Kind {
    /// `int(x)` with the text of `x`
    Int(String),
    Float,
    /// Something else, with its text if it is a name or an attribute.
    Other(String),
}

#[derive(Default)]
struct Group {
    values: Vec<(Option<Span>, Kind)>,
    /// The variable, and its first assignment of a converted value.
    variable: Option<(Name, Span)>,
    /// Somebody has declared the type.
    fixed: bool,
}

impl Group {
    fn floats(&self) -> bool {
        self.values.iter().any(|v| matches!(v.1, Kind::Float))
    }

    fn is_sure(&self) -> bool {
        self.floats() && self.values.iter().any(|v| matches!(v.1, Kind::Int(_)))
    }

    /// `int(x)` and `x`
    fn is_possible(&self) -> bool {
        self.values.iter().any(|v| matches!(&v.1, Kind::Int(a) if !a.is_empty() && self.values.iter().any(|w| matches!(&w.1, Kind::Other(b) if a == b))))
    }
}

#[derive(Default)]
struct Finder {
    /// In the order of the text, so that the numbers stay the same in every round.
    groups: Vec<Group>,
    known: HashMap<(u32, String), usize>,
    scopes: u32,
    scope: u32,
    classes: HashSet<Name>,
}

impl Numbers {
    /// The groups in a module.
    pub fn add(&mut self, b: &Block) {
        for g in finder(b).groups.iter().filter(|g| !g.fixed) {
            let sure = g.is_sure();
            if sure || g.is_possible() {
                let i = self.count;
                self.count += 1;
                self.members.extend(g.values.iter().filter_map(|v| Some((v.0?, i))));
                if sure {
                    self.sure.insert(i);
                }
            }
        }
    }
}

/// Variables that get both `float(x)` and `int(x)`: if these values never meet, they are better off with a variable each.
pub fn variables(b: &Block) -> Vec<(Name, Span)> {
    let groups = finder(b).groups.into_iter().filter(|g| !g.fixed && (g.is_sure() || g.is_possible()));
    groups.filter_map(|g| g.variable).collect()
}

/// A function that says `-> int | float` and means it.
pub fn returns_both(f: &FuncDef) -> bool {
    if !f.body.marks().has(Mark::TO_INT) {
        return false;
    }
    let mut w = Finder::default();
    w.block(&f.body);
    let group = w.known.get(&(0, "return".into())).map(|i| &w.groups[*i]);
    group.is_some_and(|g| g.is_sure() || g.is_possible())
}

fn finder(b: &Block) -> Finder {
    if !Marks::of(b).has(Mark::TO_INT) {
        return Finder::default();
    }
    let classes = b.iter().filter_map(|s| if let StmtKind::Class(c) = &s.kind { Some(c.name.name.clone()) } else { None });
    let mut w = Finder { classes: classes.collect(), ..Finder::default() };
    w.block(b);
    w
}

/// `x`, `self.x`, `row.size`
fn text(e: &Expr) -> String {
    match &e.kind {
        ExprKind::Name(n) => n.to_string(),
        ExprKind::Attr { obj, name, .. } => match text(obj) {
            o if o.is_empty() => o,
            o => format!("{o}.{}", name.name),
        },
        _ => String::new(),
    }
}

impl Finder {
    fn group(&mut self, key: &str) -> &mut Group {
        let key = (self.scope, key.to_string());
        let i = *self.known.entry(key).or_insert_with(|| {
            self.groups.push(Group::default());
            self.groups.len() - 1
        });
        &mut self.groups[i]
    }

    fn inner(&mut self, f: impl FnOnce(&mut Self)) {
        self.scopes += 1;
        let outer = std::mem::replace(&mut self.scope, self.scopes);
        f(self);
        self.scope = outer;
    }

    fn function(&mut self, f: &FuncDef) {
        // A group that matters has an int made on purpose.
        if !f.body.marks().has(Mark::TO_INT) {
            return;
        }
        self.inner(|w| {
            w.block(&f.body);
            if f.ret.is_some() {
                w.group("return").fixed = true;
            }
            for p in f.params.iter().filter(|p| p.ty.is_some()) {
                w.group(&format!("var {}", p.name.name)).fixed = true;
            }
        });
    }

    fn block(&mut self, b: &Block) {
        for s in b {
            match &s.kind {
                StmtKind::Func(f) => self.function(f),
                StmtKind::Class(c) => c.methods.iter().for_each(|m| self.function(m)),
                StmtKind::Enum(c) => c.methods.iter().for_each(|m| self.function(m)),
                StmtKind::Extend(c) => c.methods.iter().for_each(|m| self.function(m)),
                StmtKind::Assign { targets, value } if targets.len() == 1 => self.assign(&targets[0], value),
                StmtKind::Decl { target, ty, value, .. } => {
                    if let (Some(_), ExprKind::Name(n)) = (ty, &target.kind) {
                        self.group(&format!("var {n}")).fixed = true;
                    }
                    if let Some(v) = value {
                        self.assign(target, v);
                    }
                }
                StmtKind::Return(Some(e)) => self.expr(e, Some("return")),
                StmtKind::Yield(Some(e)) => self.expr(e, Some("yield")),
                _ => scan::stmt_exprs(s).for_each(|e| self.expr(e, None)),
            }
            scan::child_blocks(s).for_each(|b| self.block(b));
        }
    }

    fn assign(&mut self, t: &Expr, value: &Expr) {
        match (&t.kind, &value.kind) {
            (ExprKind::Tuple(ts), ExprKind::Tuple(vs)) if ts.len() == vs.len() => ts.iter().zip(vs).for_each(|(t, v)| self.assign(t, v)),
            (ExprKind::Name(n), _) => {
                let key = format!("var {n}");
                let before = self.group(&key).values.len();
                self.expr(value, Some(&key));
                let g = self.group(&key);
                let converted = g.values[before..].iter().any(|v| matches!(v.1, Kind::Int(_)));
                if converted {
                    g.variable.get_or_insert((n.clone(), t.span));
                }
                // `v = int(v)`: what `v` was before is in the group, too.
                g.values.push((None, Kind::Other(n.to_string())));
            }
            (ExprKind::Attr { .. }, _) if !text(t).is_empty() => self.expr(value, Some(&format!("field {}", text(t)))),
            (ExprKind::Index { obj, index }, _) => {
                self.expr(index, None);
                // `row["n"] = int(row["n"])` and `row["price"] = float(row["price"])` are two places.
                let at = match &index.kind {
                    ExprKind::Str(s) => s.to_string(),
                    ExprKind::Int(i) => i.to_string(),
                    _ => String::new(),
                };
                let key = Some(text(obj)).filter(|t| !t.is_empty()).map(|t| format!("item {t} {at}"));
                self.expr(value, key.as_deref());
            }
            _ => self.expr(value, None),
        }
    }

    /// `place`: where the value goes.
    fn expr(&mut self, e: &Expr, place: Option<&str>) {
        let mut kind = Kind::Other(text(e));
        match &e.kind {
            ExprKind::Cond { cond, then, other } => {
                self.expr(cond, None);
                let own = format!("if {}", e.span.lo);
                let place = place.unwrap_or(&own);
                self.expr(then, Some(place));
                return self.expr(other, Some(place));
            }
            ExprKind::Tuple(xs) => {
                for (i, x) in xs.iter().enumerate() {
                    self.expr(x, place.map(|p| format!("{p} {i}")).as_deref());
                }
                return;
            }
            ExprKind::Lambda { body, .. } => {
                return self.inner(|w| match body {
                    LambdaBody::Expr(e) => w.expr(e, Some("return")),
                    LambdaBody::Block(b) => w.block(b),
                });
            }
            ExprKind::Call { callee, args } => {
                self.expr(callee, None);
                let to = match &callee.kind {
                    ExprKind::Name(n) => match (&**n, &args[..]) {
                        ("int" | "round", [a]) if a.name.is_none() => {
                            kind = Kind::Int(text(&a.value));
                            None
                        }
                        ("float", [_]) => {
                            kind = Kind::Float;
                            None
                        }
                        // `Num(int(text))` and `Num(float(text))`
                        _ => self.classes.contains(n).then(|| n.to_string()),
                    },
                    ExprKind::Attr { name, .. } => {
                        let fills = matches!(&*name.name, "append" | "appendleft" | "insert" | "add" | "push" | "put" | "setdefault");
                        let t = text(callee);
                        (fills && !t.is_empty()).then_some(t)
                    }
                    _ => None,
                };
                for (i, a) in args.iter().enumerate() {
                    let place = to.as_ref().map(|t| match &a.name {
                        Some(n) => format!("{t} {}", n.name),
                        None => format!("{t} {i}"),
                    });
                    self.expr(&a.value, place.as_deref());
                }
            }
            _ => scan::each_child(e, &mut |x| self.expr(x, None)),
        }
        if let Some(p) = place {
            self.group(p).values.push((Some(e.span), kind));
        }
    }
}
