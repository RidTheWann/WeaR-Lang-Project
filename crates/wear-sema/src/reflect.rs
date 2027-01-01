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

/// Names in the functions made here.
const KEY: &str = "__key";
const ARGS: &str = "__args";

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
    block(body, &Pass { classes: Rc::new(classes), class: None, body: vec![], spread: vec![] });
}

/// The same for the body of one method of `class`.
pub fn body(module: &Block, class: &Name, b: &mut Block) {
    if uses(b) {
        block(b, &Pass::new(Rc::new(classes(module)), class, b));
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
    /// `method = getattr(self, "op_" + op)` with methods of different kinds, where the only calls are `method(*args)`:
    /// the variable, and the place of the `getattr`. The methods get the arguments as one list.
    spread: Vec<(Name, Span)>,
}

fn block(b: &mut Block, p: &Pass) {
    for s in b {
        match &mut s.kind {
            StmtKind::Class(c) if c.methods.iter().any(|m| uses(&m.body)) => {
                let c = Rc::make_mut(c);
                for m in c.methods.iter_mut().filter(|m| uses(&m.body)) {
                    let m = Rc::make_mut(m);
                    let p = Pass::new(p.classes.clone(), &c.name.name, &m.body);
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
    fn new(classes: Rc<HashMap<Name, Class>>, class: &Name, body: &Block) -> Pass {
        let mut p = Pass { classes, class: Some(class.clone()), body: body.clone(), spread: vec![] };
        let mut names = vec![];
        held(body, &mut names);
        for n in names {
            let (mut values, mut calls) = (vec![], vec![]);
            assigned(body, &n, &mut values);
            calls_of(body, &n, &mut calls);
            if let ([Some(v)], false, true) = (&values[..], calls.is_empty(), calls.iter().all(|a| star_only(a))) {
                if p.differ(v) {
                    p.spread.push((n, v.span));
                }
            }
        }
        p
    }

    /// `getattr(self, "op_" + op)` finds methods that take different numbers of arguments.
    fn differ(&self, e: &Expr) -> bool {
        let ExprKind::Call { callee, args } = &e.kind else { return false };
        let [Arg { value: o, .. }, Arg { value: key, .. }, ..] = &args[..] else { return false };
        if !is(callee, "getattr") || !is(o, "self") {
            return false;
        }
        let Some((begin, Rest::Other)) = self.split(key) else { return false };
        let methods = self.methods(&begin);
        let count = |m: &Rc<FuncDef>| (m.params.len(), m.params.iter().any(|p| p.star || p.default.is_some()));
        methods.first().is_some_and(|f| methods.iter().any(|m| count(m) != count(f) || count(m).1))
    }

    fn expr(&self, e: &mut Expr) {
        // `lambda c: setattr(c, "retries", 7)`
        if let ExprKind::Lambda { body: body @ LambdaBody::Expr(_), .. } = &mut e.kind {
            let LambdaBody::Expr(x) = &*body else { return };
            if let ExprKind::Call { callee, args } = &x.kind {
                if let (true, [o, Arg { value: Expr { kind: ExprKind::Str(n), span }, .. }, v]) = (is(callee, "setattr"), &args[..]) {
                    let set = StmtKind::Assign { targets: vec![attr_of(o.value.clone(), n, *span)], value: v.value.clone() };
                    *body = LambdaBody::Block(Rc::new(vec![stmt(set, x.span)]));
                }
            }
        }
        let mut spread = self.spread.iter().any(|s| s.1 == e.span);
        if let ExprKind::Call { callee, args } = &mut e.kind {
            let direct = star_only(args) && self.differ(callee);
            if direct || matches!(&callee.kind, ExprKind::Name(n) if self.spread.iter().any(|s| s.0 == *n)) {
                let list = Expr { span: args[0].value.span, kind: ExprKind::List(vec![args[0].value.clone()]) };
                args[0].value = list;
            }
            if direct {
                self.get(callee, true);
                return;
            }
        } else {
            spread = false;
        }
        self.get(e, spread);
    }

    /// Replaces a `getattr` or `hasattr`.
    fn get(&self, e: &mut Expr, spread: bool) {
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
            _ if has => Some(self.is_method(key, &methods, span)),
            _ if methods.is_empty() => None,
            _ => {
                let silent = no_result(&methods[0]);
                if spread || methods.iter().any(|m| no_result(m) != silent || !self.owners(m).is_empty()) {
                    return *e = self.choice(key, default, &methods, spread, span);
                }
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

    /// One function that calls the method with the name `key`, for methods that do not have the same type. With `spread`
    /// it takes the arguments as a list.
    fn choice(&self, key: &Expr, default: Option<&Expr>, methods: &[Rc<FuncDef>], spread: bool, span: Span) -> Expr {
        let text = |s: &str| Expr { kind: ExprKind::Str(s.into()), span };
        let plain = methods[0].params.len().saturating_sub(1);
        let names: Vec<Name> = if spread { vec![ARGS.into()] } else { (0..plain).map(|i| format!("__arg{i}").into()).collect() };
        let given = || names.iter().map(|n| name(n, span)).collect::<Vec<_>>();
        let own = |d: &Expr| match &d.kind {
            ExprKind::Attr { obj, name, .. } if is(obj, "self") => self.methods("").into_iter().find(|m| m.name.name == name.name),
            _ => None,
        };
        let other = default.and_then(own);
        let silent = methods.iter().chain(&other).all(|m| no_result(m));
        let run = |m: &Rc<FuncDef>| if spread { self.over_list(m, silent, span) } else { self_call(m, given(), silent, span) };
        let some = methods.iter().any(|m| !self.owners(m).is_empty());
        let mut branches = vec![];
        for m in methods {
            let is_name = Expr { kind: ExprKind::Compare(Box::new(name(KEY, span)), vec![(CmpOp::Eq, text(&m.name.name))]), span };
            branches.extend(self.if_owned(m, is_name).into_iter().map(|c| (c, run(m))));
        }
        let last = match (default, &other) {
            (Some(d), None) if !matches!(d.kind, ExprKind::None) => {
                let args = match spread {
                    true => vec![Expr { kind: ExprKind::Star(Box::new(name(ARGS, span))), span }],
                    false => given(),
                };
                vec![stmt(StmtKind::Return(Some(call(d.clone(), args, span))), span)]
            }
            (_, Some(m)) => run(m),
            _ if some => {
                let mut parts = [text("'"), attr_of(call(name("type", span), vec![name("self", span)], span), "__name__", span), text("' object has no attribute '"), name(KEY, span)];
                let first = std::mem::replace(&mut parts[0], text(""));
                let whole = parts.into_iter().skip(1).chain([text("'")]).fold(first, |a, b| Expr { kind: ExprKind::Binary(BinOp::Add, Box::new(a), Box::new(b)), span });
                vec![stmt(StmtKind::Raise(Some(call(name("AttributeError", span), vec![whole], span)), None), span)]
            }
            // Only these names get here.
            _ => branches.pop().map(|b| b.1).unwrap_or_default(),
        };
        let body = if branches.is_empty() { last } else { vec![stmt(StmtKind::If { branches, orelse: Some(last) }, span)] };
        // What the checker learns about a function belongs to its place, so the two have different ones.
        let inner = lambda(names.iter().map(|n| param(n.clone(), None, span)).collect(), body, key.span);
        // The name is the one of now, also when the function is called later.
        let outer = lambda(vec![param(KEY, None, span)], vec![stmt(StmtKind::Return(Some(inner)), span)], span);
        match default {
            None if !some => {
                let known = methods.iter().map(|m| text(&m.name.name));
                let table = Expr { kind: ExprKind::Dict(known.map(|n| (Some(n.clone()), n)).collect()), span };
                call(outer, vec![call(name(FROM_TABLE, span), vec![table, key.clone()], span)], span)
            }
            Some(Expr { kind: ExprKind::None, .. }) => {
                let test = self.is_method(key, methods, span);
                let none = Expr { kind: ExprKind::None, span };
                Expr { kind: ExprKind::Cond { cond: Box::new(test), then: Box::new(call(outer, vec![key.clone()], span)), other: Box::new(none) }, span }
            }
            _ => call(outer, vec![key.clone()], span),
        }
    }

    /// The classes below this one that have the method, if this one does not have it.
    fn owners(&self, m: &FuncDef) -> Vec<Name> {
        let Some(class) = &self.class else { return vec![] };
        let has = |c: &Name| self.classes.get(c).is_some_and(|c| c.methods.iter().any(|o| o.name.name == m.name.name));
        if self.classes.keys().any(|c| has(c) && self.is_below(class, c)) {
            return vec![];
        }
        let mut found: Vec<Name> = self.classes.keys().filter(|c| has(c) && self.is_below(c, class)).cloned().collect();
        found.sort();
        let top = |c: &Name| !found.iter().any(|b| b != c && self.is_below(c, b));
        found.iter().filter(|c| top(c)).cloned().collect()
    }

    /// `test`, and that `self` has the method: one condition for each class that brings it.
    fn if_owned(&self, m: &FuncDef, test: Expr) -> Vec<Expr> {
        let owners = self.owners(m);
        if owners.is_empty() {
            return vec![test];
        }
        let span = test.span;
        let is_one = |c: Name| call(name("isinstance", span), vec![name("self", span), name(&c, span)], span);
        owners.into_iter().map(|c| Expr { kind: ExprKind::And(Box::new(test.clone()), Box::new(is_one(c))), span }).collect()
    }

    /// `key` is the name of one of these methods, and `self` has it.
    fn is_method(&self, key: &Expr, methods: &[Rc<FuncDef>], span: Span) -> Expr {
        let text = |m: &Rc<FuncDef>| Expr { kind: ExprKind::Str(m.name.name.clone()), span };
        let (all, some): (Vec<_>, Vec<_>) = methods.iter().partition(|m| self.owners(m).is_empty());
        let compare = |op: CmpOp, e: Expr| Expr { kind: ExprKind::Compare(Box::new(key.clone()), vec![(op, e)]), span };
        let first = (!all.is_empty() || some.is_empty()).then(|| compare(CmpOp::In, Expr { kind: ExprKind::List(all.into_iter().map(text).collect()), span }));
        let others = some.into_iter().flat_map(|m| self.if_owned(m, compare(CmpOp::Eq, text(m))));
        let either = |a: Expr, b: Expr| Expr { kind: ExprKind::Or(Box::new(a), Box::new(b)), span };
        first.into_iter().chain(others).reduce(either).unwrap_or_else(|| Expr { kind: ExprKind::Bool(false), span })
    }

    /// `self.op_add(args[0], args[1])`, after a look at the length of the list.
    fn over_list(&self, m: &Rc<FuncDef>, silent: bool, span: Span) -> Block {
        let of_class = |d: &Decorator| matches!(&d.expr.kind, ExprKind::Name(n) if matches!(&**n, "static" | "staticmethod"));
        let me = usize::from(!m.decorators.iter().any(of_class));
        let params = &m.params[me.min(m.params.len())..];
        let star = params.iter().any(|p| p.star);
        let plain: Vec<&Param> = params.iter().filter(|p| !p.star && !p.named && !p.rest).collect();
        let least = plain.iter().filter(|p| p.default.is_none()).count();
        let number = |n: usize| Expr { kind: ExprKind::Int(n as u64), span };
        let text = |s: String| Expr { kind: ExprKind::Str(s.into()), span };
        let length = || call(name("len", span), vec![name(ARGS, span)], span);
        let is_len = |n: usize| Expr { kind: ExprKind::Compare(Box::new(length()), vec![(CmpOp::Eq, number(n))]), span };
        let fail = |e: Expr| stmt(StmtKind::Raise(Some(call(name("TypeError", span), vec![e], span)), None), span);
        let owner = self.classes.iter().filter(|c| c.1.methods.iter().any(|o| Rc::ptr_eq(o, m))).map(|c| &**c.0).min().unwrap_or("");
        let title = format!("{owner}.{}()", m.name.name);
        let run = |n: usize, rest: bool| {
            let at = |i: usize| Expr { kind: ExprKind::Index { obj: Box::new(name(ARGS, span)), index: Box::new(number(i)) }, span };
            let mut given: Vec<Expr> = (0..n).map(at).collect();
            if rest {
                let from = Expr { kind: ExprKind::Slice { obj: Box::new(name(ARGS, span)), lo: Some(Box::new(number(n))), hi: None, step: None }, span };
                given.push(Expr { kind: ExprKind::Star(Box::new(from)), span });
            }
            self_call(m, given, silent, span)
        };
        let mut branches = vec![];
        for n in 0..least {
            let missing: Vec<String> = plain[n..least].iter().map(|p| format!("'{}'", p.name.name)).collect();
            let s = if missing.len() == 1 { "" } else { "s" };
            let list = match &missing[..] {
                [a, b] => format!("{a} and {b}"),
                [first @ .., last] if !first.is_empty() => format!("{}, and {last}", first.join(", ")),
                all => all.join(", "),
            };
            branches.push((is_len(n), vec![fail(text(format!("{title} missing {} required positional argument{s}: {list}", missing.len())))]));
        }
        branches.extend((least..plain.len()).map(|n| (is_len(n), run(n, false))));
        let last = if star {
            run(plain.len(), true)
        } else {
            branches.push((is_len(plain.len()), run(plain.len(), false)));
            let (lo, hi) = (least + me, plain.len() + me);
            let takes = if lo == hi { hi.to_string() } else { format!("from {lo} to {hi}") };
            let s = if lo == 1 && hi == 1 { "" } else { "s" };
            let given = Expr { kind: ExprKind::Binary(BinOp::Add, Box::new(length()), Box::new(number(me))), span };
            let parts = [text(format!("{title} takes {takes} positional argument{s} but ")), call(name("str", span), vec![given], span), text(" were given".into())];
            let whole = parts.into_iter().reduce(|a, b| Expr { kind: ExprKind::Binary(BinOp::Add, Box::new(a), Box::new(b)), span });
            vec![fail(whole.unwrap_or_else(|| text(title.clone())))]
        };
        if branches.is_empty() { last } else { vec![stmt(StmtKind::If { branches, orelse: Some(last) }, span)] }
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

    /// The method `name` of the class, and those of the classes above it and below it.
    fn all_of(&self, name: &Name) -> Vec<&Rc<FuncDef>> {
        let Some(class) = &self.class else { return vec![] };
        let related = self.classes.iter().filter(|(c, _)| self.is_below(c, class) || self.is_below(class, c));
        related.filter_map(|(_, c)| c.methods.iter().find(|m| m.name.name == *name)).collect()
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
        let (all, some): (Vec<_>, Vec<_>) = pairs.iter().partition(|p| self.owners(p.1).is_empty());
        let kinds = Expr { kind: ExprKind::Tuple(all.iter().map(|p| name(&p.0, span)).collect()), span };
        let every = (!all.is_empty()).then(|| compare(x.clone(), CmpOp::In, kinds));
        let others = some.into_iter().flat_map(|(c, m)| self.if_owned(m, compare(x.clone(), CmpOp::Is, name(c, span))));
        let either = |a: Expr, b: Expr| Expr { kind: ExprKind::Or(Box::new(a), Box::new(b)), span };
        let test = every.into_iter().chain(others).reduce(either)?;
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
            let test = compare(name(&names[0], span), CmpOp::Is, name(c, span));
            self.if_owned(m, test).into_iter().map(|t| (t, body.clone())).collect::<Vec<_>>()
        };
        let fail = || {
            let text = Expr { kind: ExprKind::Str(format!("the object has no method for this class that begins with `{begin}`").into()), span };
            stmt(StmtKind::Raise(Some(call(name("AttributeError", span), vec![text], span)), None), span)
        };
        let last = match default {
            Some(d) if !matches!(d.kind, ExprKind::None) => {
                let run = call(d.clone(), args(), span);
                let all = match &d.kind {
                    ExprKind::Attr { obj, name, .. } if is(obj, "self") => self.all_of(&name.name),
                    _ => vec![],
                };
                let raises = |m: &&Rc<FuncDef>| matches!(m.body.last().map(|s| &s.kind), Some(StmtKind::Raise(..)));
                match all.first().filter(|_| all.iter().all(|m| no_result(m))) {
                    // It only raises an error, so there is no result that could have another type.
                    Some(_) if !silent && all.iter().all(raises) => vec![stmt(StmtKind::Expr(run), span), fail()],
                    Some(_) if !silent => vec![stmt(StmtKind::Expr(run), span), stmt(StmtKind::Return(Some(Expr { kind: ExprKind::None, span })), span)],
                    _ => vec![give(run)],
                }
            }
            _ => vec![fail()],
        };
        let choice = StmtKind::If { branches: pairs.iter().flat_map(branch).collect(), orelse: Some(last) };
        let params = names.iter().map(|n| param(n.clone(), None, span)).collect();
        let f = Expr { kind: ExprKind::Lambda { params, body: LambdaBody::Block(Rc::new(vec![stmt(choice, span)])) }, span };
        if default.is_some_and(|d| matches!(d.kind, ExprKind::None)) {
            let none = Expr { kind: ExprKind::None, span };
            return Some(Expr { kind: ExprKind::Cond { cond: Box::new(test), then: Box::new(f), other: Box::new(none) }, span });
        }
        Some(f)
    }
}

fn lambda(params: Vec<Param>, body: Block, span: Span) -> Expr {
    Expr { kind: ExprKind::Lambda { params, body: LambdaBody::Block(Rc::new(body)) }, span }
}

/// `return self.m(...)`; other methods have a result, so one without returns none.
fn self_call(m: &FuncDef, args: Vec<Expr>, silent: bool, span: Span) -> Block {
    let run = call(attr("self", &m.name, span), args, span);
    match (no_result(m), silent) {
        (true, true) => vec![stmt(StmtKind::Expr(run), span)],
        (true, false) => vec![stmt(StmtKind::Expr(run), span), stmt(StmtKind::Return(Some(Expr { kind: ExprKind::None, span })), span)],
        _ => vec![stmt(StmtKind::Return(Some(run)), span)],
    }
}

/// `f(*args)`
fn star_only(args: &[Arg]) -> bool {
    matches!(args, [Arg { name: None, value: Expr { kind: ExprKind::Star(_), .. } }])
}

/// Variables that hold what a `getattr` found.
fn held(b: &Block, out: &mut Vec<Name>) {
    for s in b {
        if let StmtKind::Assign { targets, value: Expr { kind: ExprKind::Call { callee, .. }, .. } } = &s.kind {
            if let ([Expr { kind: ExprKind::Name(n), .. }], true) = (&targets[..], is(callee, "getattr")) {
                if !out.contains(n) {
                    out.push(n.clone());
                }
            }
        }
        scan::child_blocks(s).into_iter().for_each(|b| held(b, out));
    }
}

/// The arguments of all calls `n(...)`.
fn calls_of<'a>(b: &'a Block, n: &Name, out: &mut Vec<&'a [Arg]>) {
    fn look<'a>(e: &'a Expr, n: &Name, out: &mut Vec<&'a [Arg]>) {
        if let ExprKind::Call { callee, args } = &e.kind {
            if is(callee, n) {
                out.push(args);
            }
        }
        scan::each_child(e, &mut |x| look(x, n, out));
    }
    for s in b {
        scan::stmt_exprs(s).into_iter().for_each(|e| look(e, n, out));
        scan::child_blocks(s).into_iter().for_each(|b| calls_of(b, n, out));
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
