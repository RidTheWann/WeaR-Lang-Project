//! `@cache` for programs that look at the cache, and `@lru_cache` with a limit.
//!
//! ```text
//!     const fib.caches = __Caches(128)
//!     def fib(n):
//!         if fib.cache is None: fib.cache = __Cache(fib.caches)
//!         var fib.part = fib.cache!
//!         var fib.key = n
//!         var fib.slot = fib.part.find(fib.key)
//!         if fib.slot < 0:
//!             var fib.new = fib.raw(n)
//!             fib.part.add(fib.key, fib.new)
//!             return fib.new
//!         return fib.part.values[fib.slot]
//! ```
//!
//! `fib.caches` knows the caches of all instances of the function; `fib.cache_info()` asks it.

use super::*;

/// The variable with the `__Caches` of a function; the place tells functions with one name apart.
pub fn caches_name(f: &Ident) -> String {
    format!("{}.caches{}", f.name, f.span.lo)
}

/// Rewrites what `Pass::cached` has made. The statement belongs in front of the function.
pub(super) fn counted(f: &mut FuncDef, limit: Expr, nested: bool) -> Block {
    let at = f.name.span;
    let n = f.name.name.clone();
    let own = |part: &str| name(&format!("{n}.{part}"), at);
    let member = |part: &str, field: &str| Expr { kind: ExprKind::Attr { obj: Box::new(own(part)), name: ident(field, at), optional: false }, span: at };
    let var = |part: &str, value: Expr| stmt(StmtKind::Decl { kind: DeclKind::Var, target: own(part), ty: None, value: Some(value) }, at);
    let caches = caches_name(&f.name);
    let made = call(name("__Cache", at), vec![name(&caches, at)], at);
    let tools = call(name("__Caches", at), vec![limit], at);
    let mut before = vec![];
    let mut body = vec![];
    if nested {
        let assign = |n: String, value: Expr| stmt(StmtKind::Assign { targets: vec![name(&n, at)], value }, at);
        before.extend([assign(caches, tools), assign(format!("{n}.cache"), made)]);
        body.push(var("part", own("cache")));
    } else {
        before.push(stmt(StmtKind::Decl { kind: DeclKind::Const, target: name(&caches, at), ty: None, value: Some(tools) }, at));
        let none = Expr { kind: ExprKind::Compare(Box::new(own("cache")), vec![(CmpOp::Is, Expr { kind: ExprKind::None, span: at })]), span: at };
        let fill = stmt(StmtKind::Assign { targets: vec![own("cache")], value: made }, at);
        body.push(stmt(StmtKind::If { branches: vec![(none, vec![fill])], orelse: None }, at));
        body.push(var("part", Expr { kind: ExprKind::Unwrap(Box::new(own("cache"))), span: at }));
    }
    for s in std::mem::take(&mut f.body) {
        match s.kind {
            StmtKind::If { mut branches, .. } => {
                body.push(var("slot", call(member("part", "find"), vec![own("key")], at)));
                let old = branches.pop().map(|b| b.1).unwrap_or_default();
                let add = |value: Expr| stmt(StmtKind::Expr(call(member("part", "add"), vec![own("key"), value], at)), at);
                let mut run = vec![];
                match old.len() {
                    // `fib.cache[fib.key] = fib.raw(n)`
                    1 => {
                        for s in old {
                            if let StmtKind::Assign { value, .. } = s.kind {
                                run.push(var("new", value));
                            }
                        }
                        run.extend([add(own("new")), stmt(StmtKind::Return(Some(own("new"))), at)]);
                    }
                    _ => {
                        run.extend(old.into_iter().take(1));
                        run.push(add(Expr { kind: ExprKind::Bool(true), span: at }));
                    }
                }
                let new = ExprKind::Compare(Box::new(own("slot")), vec![(CmpOp::Lt, Expr { kind: ExprKind::Int(0), span: at })]);
                body.push(stmt(StmtKind::If { branches: vec![(Expr { kind: new, span: at }, run)], orelse: None }, at));
            }
            StmtKind::Return(_) => {
                let kept = ExprKind::Index { obj: Box::new(member("part", "values")), index: Box::new(own("slot")) };
                body.push(stmt(StmtKind::Return(Some(Expr { kind: kept, span: at })), at));
            }
            kind => body.push(stmt(kind, s.span)),
        }
    }
    f.body = body.into();
    f.decorators.push(Decorator { expr: name("counted", at), span: at });
    before
}

/// The program asks for `cache_info()` somewhere: every `@cache` counts.
pub fn count_all(b: &mut Block) {
    let all = |f: &mut FuncDef, nested: bool| counted(f, Expr { kind: ExprKind::None, span: f.name.span }, nested);
    let mut before: Option<Name> = None;
    for mut s in std::mem::take(b) {
        let mut more = vec![];
        match &mut s.kind {
            StmtKind::Func(f) => {
                let nested = before.take().is_some_and(|n| n.strip_suffix(".cache") == Some(&f.name.name));
                let has = |m: &str| f.decorators.iter().any(|d| d.path() == m);
                let plain = (nested || has("cache")) && !has("counted");
                let f = Rc::make_mut(f);
                count_all(&mut f.body);
                if plain {
                    if nested {
                        b.pop();
                    }
                    b.extend(all(f, nested));
                }
            }
            StmtKind::Class(c) => methods(&mut Rc::make_mut(c).methods, &mut more),
            StmtKind::Enum(e) => methods(&mut Rc::make_mut(e).methods, &mut more),
            StmtKind::Extend(e) => methods(&mut Rc::make_mut(e).methods, &mut more),
            StmtKind::Assign { targets, .. } => {
                if let [Expr { kind: ExprKind::Name(n), .. }] = &targets[..] {
                    before = Some(n.clone()).filter(|n| n.ends_with(".cache"));
                }
            }
            _ => {}
        }
        blocks_mut(&mut s, &mut count_all);
        b.push(s);
        b.append(&mut more);
    }
    fn methods(ms: &mut [Rc<FuncDef>], more: &mut Block) {
        for m in ms {
            let marks = |n: &str| m.decorators.iter().any(|d| d.path() == n);
            let plain = marks("cache") && !marks("counted");
            let m = Rc::make_mut(m);
            count_all(&mut m.body);
            if plain {
                more.extend(counted(m, Expr { kind: ExprKind::None, span: m.name.span }, false));
            }
        }
    }
}
