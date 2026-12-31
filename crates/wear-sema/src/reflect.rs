//! `getattr`, `setattr` and `hasattr` with names that the program shows.
//!
//! `getattr(p, "x")` is `p.x`. `getattr(self, "visit_" + type(node).__name__)` is a choice between
//! the methods that begin with `visit_`, made with `type(node) is A`, so every method gets its own kind of
//! node. With any other rest of the name the methods come from a dict.

use crate::decorate::{attr, blocks_mut, call, ident, exprs_mut, name, no_result, param, rewrite_expr, stmt};
use crate::scan::{self, Name};
use std::collections::HashMap;
use std::rc::Rc;
use wear_syntax::ast::*;
use wear_syntax::source::Span;

/// `hasattr(x, "name")`, answered by the checker.
pub const HAS: &str = "__hasattr";

/// `getattr(self, name)` with the methods in a dict
pub const FROM_TABLE: &str = "__attr_of";

struct Class {
    bases: Vec<Name>,
    methods: Vec<Rc<FuncDef>>,
}

pub fn module(body: &mut Block) {
    let known = |s: &Stmt| match &s.kind {
        StmtKind::Func(f) => matches!(&*f.name.name, "getattr" | "setattr" | "hasattr"),
        _ => false,
    };
    if body.iter().any(known) {
        return;
    }
    let classes = classes(body);
    block(body, &Pass { classes: Rc::new(classes), class: None, body: vec![] });
}

/// The same for the body of one method of `class`.
pub fn body(module: &Block, class: &Name, b: &mut Block) {
    if uses(b) {
        block(b, &Pass { classes: Rc::new(classes(module)), class: Some(class.clone()), body: b.clone() });
    }
}

fn classes(body: &Block) -> HashMap<Name, Class> {
    let mut classes = HashMap::new();
    for s in body.iter() {
        if let StmtKind::Class(c) = &s.kind {
            let last = |b: &TypeExpr| match &b.kind {
                TypeExprKind::Name { path, .. } => path.last().map(|n| n.name.clone()),
                _ => None,
            };
            classes.insert(c.name.name.clone(), Class { bases: c.bases().filter_map(last).collect(), methods: c.methods.clone() });
        }
    }
    classes
}

struct Pass {
    classes: Rc<HashMap<Name, Class>>,
    class: Option<Name>,
    /// The function around the call.
    body: Block,
}

fn block(b: &mut Block, p: &Pass) {
    for s in b {
        match &mut s.kind {
            StmtKind::Class(c) if c.methods.iter().any(|m| uses(&m.body)) => {
                let c = Rc::make_mut(c);
                for m in c.methods.iter_mut().filter(|m| uses(&m.body)) {
                    let m = Rc::make_mut(m);
                    let p = Pass { classes: p.classes.clone(), class: Some(c.name.name.clone()), body: m.body.clone() };
                    block(&mut m.body, &p);
                }
            }
            StmtKind::Func(f) if uses(&f.body) => block(&mut Rc::make_mut(f).body, p),
            _ => {}
        }
        if let StmtKind::Expr(Expr { kind: ExprKind::Call { callee, args }, .. }) = &s.kind {
            if let (true, [o, Arg { value: Expr { kind: ExprKind::Str(n), span }, .. }, v]) = (is(callee, "setattr"), &args[..]) {
                let target = attr_of(o.value.clone(), n, *span);
                s.kind = StmtKind::Assign { targets: vec![target], value: v.value.clone() };
            }
        }
        // Blocks of its own are visited as blocks, because `setattr` is a statement.
        let mut inside = vec![];
        blocks_mut(s, &mut |b| inside.push(std::mem::take(b)));
        exprs_mut(s, &mut |e| rewrite_expr(e, &mut |e| p.expr(e)));
        let mut inside = inside.into_iter();
        blocks_mut(s, &mut |b| {
            *b = inside.next().unwrap_or_default();
            block(b, p);
        });
    }
}

fn is(callee: &Expr, n: &str) -> bool {
    matches!(&callee.kind, ExprKind::Name(c) if &**c == n)
}

fn uses(b: &Block) -> bool {
    b.iter().any(|s| {
        ["getattr", "setattr", "hasattr"].iter().any(|n| scan::mentions_name(s, n))
    })
}

fn attr_of(obj: Expr, n: &str, span: Span) -> Expr {
    Expr { kind: ExprKind::Attr { obj: Box::new(obj), name: ident(n, span), optional: false }, span }
}

/// How the name of the method goes on after the text it begins with.
enum Rest<'a> {
    /// `type(x).__name__`, perhaps with `.lower()`
    Class(&'a Expr, bool),
    Other,
}

impl Pass {
    fn expr(&self, e: &mut Expr) {
        let ExprKind::Call { callee, args } = &e.kind else { return };
        let span = e.span;
        let (get, has) = (is(callee, "getattr"), is(callee, "hasattr"));
        if !get && !has || args.len() < 2 || args.len() > 3 || args.iter().any(|a| a.name.is_some()) {
            return;
        }
        let (obj, key, default) = (&args[0].value, &args[1].value, args.get(2).map(|a| &a.value));
        if let ExprKind::Str(n) = &key.kind {
            let test = || call(name(HAS, span), vec![obj.clone(), key.clone()], span);
            let field = attr_of(obj.clone(), n, key.span);
            let new = match default {
                _ if has => test().kind,
                None => field.kind,
                Some(d) if simple(obj) => ExprKind::Cond { cond: Box::new(test()), then: Box::new(field), other: Box::new(d.clone()) },
                Some(_) => return,
            };
            e.kind = new;
            return;
        }
        if !is(obj, "self") {
            return;
        }
        let Some((begin, rest)) = self.split(key) else { return };
        let methods = self.methods(&begin);
        let new = match rest {
            Rest::Class(x, lower) if simple(x) => self.by_class(x, &begin, lower, &methods, has, default, span),
            _ if has => {
                let names = methods.iter().map(|m| Expr { kind: ExprKind::Str(m.name.name.clone()), span }).collect();
                Some(Expr { kind: ExprKind::Compare(Box::new(key.clone()), vec![(CmpOp::In, Expr { kind: ExprKind::List(names), span })]), span })
            }
            _ if methods.is_empty() => None,
            _ => {
                let entry = |m: &Rc<FuncDef>| (Some(Expr { kind: ExprKind::Str(m.name.name.clone()), span }), attr("self", &m.name, span));
                let table = Expr { kind: ExprKind::Dict(methods.iter().map(entry).collect()), span };
                Some(match default {
                    None => call(name(FROM_TABLE, span), vec![table, key.clone()], span),
                    Some(d) => {
                        let get = attr_of(table, "get", span);
                        let none = matches!(d.kind, ExprKind::None);
                        call(get, if none { vec![key.clone()] } else { vec![key.clone(), d.clone()] }, span)
                    }
                })
            }
        };
        if let Some(new) = new {
            *e = new;
        }
    }

    /// `"visit_" + rest`, `f"visit_{rest}"`, or a variable that holds it.
    fn split<'a>(&'a self, e: &'a Expr) -> Option<(Name, Rest<'a>)> {
        let (begin, rest) = match &e.kind {
            ExprKind::Binary(BinOp::Add, a, b) => match &a.kind {
                ExprKind::Str(s) => (s.clone(), &**b),
                _ => return None,
            },
            ExprKind::FString(parts) => match &parts[..] {
                [FPart::Lit(s), FPart::Expr { expr, .. }] => (s.clone(), expr),
                [FPart::Lit(s), ..] => return Some((s.clone(), Rest::Other)),
                _ => return None,
            },
            ExprKind::Name(n) => {
                let mut found = vec![];
                assigned(&self.body, n, &mut found);
                return match found[..] {
                    [Some(v)] if !matches!(v.kind, ExprKind::Name(_)) => self.split(v),
                    _ => None,
                };
            }
            _ => return None,
        };
        let (rest, lower) = match &rest.kind {
            ExprKind::Call { callee, args } if args.is_empty() => match &callee.kind {
                ExprKind::Attr { obj, name, .. } if &*name.name == "lower" => (&**obj, true),
                _ => (rest, false),
            },
            _ => (rest, false),
        };
        let class = match &rest.kind {
            ExprKind::Attr { obj, name, .. } if &*name.name == "__name__" => match &obj.kind {
                ExprKind::Call { callee, args } if is(callee, "type") && args.len() == 1 => Some(&args[0].value),
                ExprKind::Attr { obj, name, .. } if &*name.name == "__class__" => Some(&**obj),
                _ => None,
            },
            _ => None,
        };
        Some((begin, class.map_or(Rest::Other, |x| Rest::Class(x, lower))))
    }

    /// Methods of the class, of the classes above it and below it, whose names begin like this.
    fn methods(&self, begin: &str) -> Vec<Rc<FuncDef>> {
        let mut out: Vec<Rc<FuncDef>> = vec![];
        let Some(class) = &self.class else { return out };
        let mut names: Vec<Name> = self.classes.keys().filter(|c| self.is_below(c, class) || self.is_below(class, c)).cloned().collect();
        names.sort();
        for m in names.iter().flat_map(|n| &self.classes[n].methods) {
            let rest = m.name.name.strip_prefix(begin);
            if rest.is_some_and(|r| !r.is_empty()) && !out.iter().any(|o| o.name.name == m.name.name) {
                out.push(m.clone());
            }
        }
        out
    }

    fn is_below(&self, class: &Name, base: &Name) -> bool {
        let mut line = vec![class];
        let mut at = 0;
        while let Some(c) = line.get(at).filter(|c| **c != base) {
            for b in self.classes.get(*c).into_iter().flat_map(|c| &c.bases) {
                if !line.contains(&b) {
                    line.push(b);
                }
            }
            at += 1;
        }
        at < line.len()
    }

    #[allow(clippy::too_many_arguments)]
    fn by_class(&self, x: &Expr, begin: &str, lower: bool, methods: &[Rc<FuncDef>], has: bool, default: Option<&Expr>, span: Span) -> Option<Expr> {
        let mut pairs: Vec<(Name, &Rc<FuncDef>)> = vec![];
        for m in methods {
            let rest = &m.name.name[begin.len()..];
            for c in self.classes.keys() {
                if if lower { c.to_lowercase() == rest } else { **c == *rest } {
                    pairs.push((c.clone(), m));
                }
            }
        }
        pairs.sort_by(|a, b| a.0.cmp(&b.0));
        let first = pairs.first()?.1;
        // An object of a subclass has another name.
        let compare = |x: Expr, op: CmpOp, y: Expr| Expr { kind: ExprKind::Compare(Box::new(call(name("type", span), vec![x], span)), vec![(op, y)]), span };
        let kinds = Expr { kind: ExprKind::Tuple(pairs.iter().map(|p| name(&p.0, span)).collect()), span };
        let test = compare(x.clone(), CmpOp::In, kinds);
        if has {
            return Some(test);
        }
        let count = first.params.iter().skip(1).filter(|p| p.default.is_none() && !p.star).count().max(1);
        let names: Vec<Name> = (0..count).map(|i| format!("__arg{i}").into()).collect();
        let args = || names.iter().map(|n| name(n, span)).collect::<Vec<_>>();
        let silent = pairs.iter().all(|p| no_result(p.1));
        let give = |e: Expr| stmt(if silent { StmtKind::Expr(e) } else { StmtKind::Return(Some(e)) }, span);
        let branch = |(c, m): &(Name, &Rc<FuncDef>)| {
            let run = call(attr("self", &m.name, span), args(), span);
            let mut body = vec![];
            if no_result(m) && !silent {
                body.push(stmt(StmtKind::Expr(run), span));
                body.push(stmt(StmtKind::Return(Some(Expr { kind: ExprKind::None, span })), span));
            } else {
                body.push(give(run));
            }
            (compare(name(&names[0], span), CmpOp::Is, name(c, span)), body)
        };
        let fail = || {
            let text = Expr { kind: ExprKind::Str(format!("the object has no method for this class that begins with `{begin}`").into()), span };
            stmt(StmtKind::Raise(Some(call(name("AttributeError", span), vec![text], span)), None), span)
        };
        let last = match default {
            Some(d) if !matches!(d.kind, ExprKind::None) => {
                let run = call(d.clone(), args(), span);
                let method = match &d.kind {
                    ExprKind::Attr { obj, name, .. } if is(obj, "self") => self.methods("").into_iter().find(|m| m.name.name == name.name),
                    _ => None,
                };
                match method.filter(|m| no_result(m)) {
                    // It only raises an error, so there is no result that could have another type.
                    Some(m) if !silent && matches!(m.body.last().map(|s| &s.kind), Some(StmtKind::Raise(..))) => vec![stmt(StmtKind::Expr(run), span), fail()],
                    Some(_) if !silent => vec![stmt(StmtKind::Expr(run), span), stmt(StmtKind::Return(Some(Expr { kind: ExprKind::None, span })), span)],
                    _ => vec![give(run)],
                }
            }
            _ => vec![fail()],
        };
        let choice = StmtKind::If { branches: pairs.iter().map(branch).collect(), orelse: Some(last) };
        let params = names.iter().map(|n| param(n.clone(), None, span)).collect();
        let f = Expr { kind: ExprKind::Lambda { params, body: LambdaBody::Block(Rc::new(vec![stmt(choice, span)])) }, span };
        if default.is_some_and(|d| matches!(d.kind, ExprKind::None)) {
            let none = Expr { kind: ExprKind::None, span };
            return Some(Expr { kind: ExprKind::Cond { cond: Box::new(test), then: Box::new(f), other: Box::new(none) }, span });
        }
        Some(f)
    }
}

/// Reading it twice changes nothing.
fn simple(e: &Expr) -> bool {
    match &e.kind {
        ExprKind::Name(_) => true,
        ExprKind::Attr { obj, .. } => simple(obj),
        _ => false,
    }
}

/// Values that are assigned to the variable; `None` for a value that is not visible.
fn assigned<'a>(b: &'a Block, n: &Name, out: &mut Vec<Option<&'a Expr>>) {
    for s in b {
        match &s.kind {
            StmtKind::Assign { targets, value } => {
                for t in targets {
                    let mut names = vec![];
                    scan::target_names(t, &mut names);
                    if names.iter().any(|x| x.0 == *n) {
                        out.push(matches!(t.kind, ExprKind::Name(_)).then_some(value));
                    }
                }
            }
            StmtKind::Decl { target, value, .. } if is(target, n) => out.push(value.as_ref()),
            StmtKind::AugAssign { target, .. } if is(target, n) => out.push(None),
            StmtKind::For { target, .. } => {
                let mut names = vec![];
                scan::target_names(target, &mut names);
                out.extend(names.iter().filter(|x| x.0 == *n).map(|_| None));
            }
            _ => {}
        }
        scan::child_blocks(s).into_iter().for_each(|b| assigned(b, n, out));
    }
}
