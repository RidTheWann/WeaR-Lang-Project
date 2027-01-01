//! What a wrapper sees of its arguments. Its copy for the function `add` has the parameters of `add`, so `args` would show
//! default values, and arguments by name as if they had none:
//!
//! ```text
//! def log(f):
//!     def w(*args, **kwargs):
//!         print(args, kwargs)              add(1)         Python shows (1,) {}
//!         return f(*args, **kwargs)        add(1, b=2)    Python shows (1,) {'b': 2}
//!     return w
//! @log
//! def add(a, b=0): ...
//! ```
//!
//! If the wrapper looks at them and a call of the module makes such a difference, `add = log(add)` stands behind the
//! function instead, and the wrapper gets the arguments as they are given.

use super::partial::is_names;
use super::*;

/// How the module calls the functions with one name.
pub(super) struct Calls {
    /// The fewest arguments without a name
    fewest: usize,
    by_name: bool,
}

/// Calls `f` for every expression in `b`, those inside others included.
fn every(b: &Block, f: &mut dyn FnMut(&Expr)) {
    for s in b {
        match &s.kind {
            StmtKind::Func(d) => every(&d.body, f),
            StmtKind::Class(c) => c.methods.iter().for_each(|m| every(&m.body, f)),
            _ => {}
        }
        scan::stmt_exprs(s).into_iter().for_each(|e| every_part(e, f));
        scan::child_blocks(s).into_iter().for_each(|b| every(b, f));
    }
}

fn every_part(e: &Expr, f: &mut dyn FnMut(&Expr)) {
    f(e);
    if let ExprKind::Lambda { body: LambdaBody::Block(b), .. } = &e.kind {
        every(b, f);
    }
    scan::each_child(e, &mut |x| every_part(x, f));
}

pub(super) fn calls(b: &Block) -> HashMap<Name, Calls> {
    let mut all: HashMap<Name, Calls> = HashMap::new();
    every(b, &mut |e| {
        let ExprKind::Call { callee, args } = &e.kind else { return };
        let by_name = args.iter().any(|a| a.name.is_some());
        let mut note = |n: &Name, count: usize| {
            let c = all.entry(n.clone()).or_insert(Calls { fewest: count, by_name });
            c.fewest = c.fewest.min(count);
            c.by_name |= by_name;
        };
        if let ExprKind::Name(n) | ExprKind::Attr { name: Ident { name: n, .. }, .. } = &callee.kind {
            let star = args.iter().any(|a| matches!(a.value.kind, ExprKind::Star(_)));
            note(n, if star { 0 } else { args.iter().filter(|a| a.name.is_none()).count() });
        }
        // `partial(add, b=2)`
        for a in args.iter().filter(|_| by_name) {
            if let ExprKind::Name(n) = &a.value.kind {
                note(n, usize::MAX);
            }
        }
    });
    all
}

/// The functions that `b` returns in the end: `w` of `return deco` with `def deco(f): def w(*args): ...; return w`
fn wrappers(b: &Block) -> Vec<&FuncDef> {
    let back: Vec<&Name> = b.iter().filter_map(|s| if let StmtKind::Return(Some(Expr { kind: ExprKind::Name(n), .. })) = &s.kind { Some(n) } else { None }).collect();
    let defs = b.iter().filter_map(|s| if let StmtKind::Func(f) = &s.kind { Some(&**f) } else { None });
    defs.filter(|f| back.contains(&&f.name.name))
        .flat_map(|f| {
            let inner = wrappers(&f.body);
            if inner.is_empty() { vec![f] } else { inner }
        })
        .collect()
}

/// What a decorator calls with `*args` is the function that it gets, or something that it makes of it.
#[derive(Default)]
struct Own {
    func: HashSet<Name>,
    locals: HashSet<Name>,
}

impl Own {
    /// `def deco(f): ...; return w`, or a function that returns one
    fn add(&mut self, def: &FuncDef) {
        let inner: Vec<&Rc<FuncDef>> = def.body.iter().filter_map(|s| if let StmtKind::Func(f) = &s.kind { Some(f) } else { None }).collect();
        if !wrappers(&def.body).is_empty() && inner.iter().all(|f| wrappers(&f.body).is_empty()) {
            self.func.extend(def.params.iter().map(|p| p.name.name.clone()).find(|n| &**n != "self"));
            self.locals.extend(inner.iter().flat_map(|f| scan::plain_locals(&f.body, &[], false).into_keys()));
            self.locals.extend(scan::plain_locals(&def.body, &[], false).into_keys());
        }
        inner.iter().for_each(|f| self.add(f));
    }

    fn is_func(&self, x: &Expr) -> bool {
        match &x.kind {
            ExprKind::Name(m) => self.func.contains(m),
            ExprKind::Attr { obj, .. } => matches!(&obj.kind, ExprKind::Name(m) if &**m == "self"),
            _ => false,
        }
    }

    /// `f(*args)`, `self.f(*args)`, `pool.submit(f, *args)`, but not `print(f, *args)`
    fn gets(&self, callee: &Expr, args: &[Arg]) -> bool {
        let shows = matches!(&callee.kind, ExprKind::Name(m) | ExprKind::Attr { name: Ident { name: m, .. }, .. } if SHOW.contains(&&**m));
        let is_local = matches!(&callee.kind, ExprKind::Name(m) if self.locals.contains(m));
        is_local || self.is_func(callee) || !shows && args.iter().any(|a| self.is_func(&a.value))
    }
}

/// Functions and methods that show their arguments or keep them
const SHOW: [&str; 16] =
    ["print", "cetak", "format", "log", "debug", "info", "warning", "error", "critical", "exception", "write", "append", "str", "repr", "list", "tuple"];

/// `b` does more with the variable `n` than to pass it on, `f(*n)`, or to use it as a key, `cache[n]`.
fn reads(b: &Block, n: &Name, own: &Own) -> bool {
    fn expr(e: &Expr, n: &Name, own: &Own) -> bool {
        let is = |x: &Expr| matches!(&x.kind, ExprKind::Name(m) if m == n);
        let passed = |a: &Arg| matches!(&a.value.kind, ExprKind::Star(x) if is(x)) || is_names(a) && is(&a.value);
        match &e.kind {
            ExprKind::Name(m) => m == n,
            ExprKind::Call { callee, args } => {
                let key = matches!(&callee.kind, ExprKind::Attr { name, .. } if matches!(&*name.name, "get" | "setdefault" | "pop"));
                let hands_on = own.gets(callee, args);
                let harmless = |i: usize, a: &Arg| hands_on && passed(a) || key && i == 0 && is(&a.value);
                expr(callee, n, own) || args.iter().enumerate().any(|(i, a)| !harmless(i, a) && expr(&a.value, n, own))
            }
            ExprKind::Index { obj, index } if is(index) => expr(obj, n, own),
            ExprKind::Compare(a, rest) if is(a) && rest.iter().all(|r| matches!(r.0, CmpOp::In | CmpOp::NotIn)) => rest.iter().any(|r| expr(&r.1, n, own)),
            ExprKind::Lambda { body: LambdaBody::Block(b), .. } => reads(b, n, own),
            _ => {
                let mut found = false;
                scan::each_child(e, &mut |x| found |= expr(x, n, own));
                found
            }
        }
    }
    b.iter().any(|s| {
        matches!(&s.kind, StmtKind::Func(f) if reads(&f.body, n, own)) || scan::stmt_exprs(s).into_iter().any(|e| expr(e, n, own)) || scan::child_blocks(s).into_iter().any(|b| reads(b, n, own))
    })
}

/// `b` uses the `**kwargs` that the parser has dropped: an empty dict stands there, in the place of the name.
fn reads_dropped(b: &Block) -> bool {
    let mut found = false;
    every(b, &mut |e| found |= matches!(&e.kind, ExprKind::Call { callee, args } if args.is_empty() && matches!(callee.kind, ExprKind::Index { .. }) && callee.span == e.span));
    found
}

/// A decorator whose wrapper `def w(**options)` takes nothing by place: the names count, which a wrapper with the
/// parameters of the decorated function would not have.
fn takes_names(w: &FuncDef) -> bool {
    w.params.iter().any(|p| p.rest) && !w.params.iter().any(|p| p.star)
}

impl Pass<'_> {
    /// One of the decorators `calls` has to get the arguments of `f` as the calls give them. `class`: of the method `f`.
    /// `fixed`: `f` cannot be replaced.
    pub(super) fn as_given(&mut self, f: &FuncDef, calls: &[(Decorator, Target)], class: Option<&ClassInfo>, fixed: bool) -> bool {
        let skip = usize::from(class.is_some());
        // All versions of a method have the same parameters, and only a known coroutine can be awaited.
        let fixed = fixed || f.is_async || class.is_some_and(|c| self.has_versions(c, &f.name.name));
        let places = f.params.iter().skip(skip).filter(|p| !p.star && !p.named && !p.rest).count();
        let (by_name, fills) = self.calls.get(&f.name.name).map_or((false, false), |c| (c.by_name, c.fewest < places));
        let fills = fills && f.params.iter().any(|p| p.default.is_some() && !p.rest);
        let mut needed = false;
        for (d, t) in calls {
            let g = match t {
                Target::Func(g, ..) => g,
                // `@Limit(3)`, whose `__call__` gets the function
                _ => match self.classes.get(d.path().as_str()).and_then(|c| c.methods.iter().find(|m| &*m.name.name == "__call__")) {
                    Some(m) => m,
                    None => continue,
                },
            };
            let mut own = Own::default();
            own.add(g);
            for w in wrappers(&g.body) {
                let sees = |p: Option<&Param>| p.is_some_and(|p| reads(&w.body, &p.name.name, &own));
                let (args, names) = (sees(w.params.iter().find(|p| p.star)), sees(w.params.iter().find(|p| p.rest)));
                self.misses_names |= by_name && !self.keep_names && reads_dropped(&w.body);
                let differs = by_name && (args || names) || fills && args;
                needed |= takes_names(w) || !fixed && differs;
                if fixed && differs {
                    let (deco, f) = (d.path(), &f.name.name);
                    let w = Diag::warning(
                        d.span,
                        format!("`@{deco}` gets the values of all parameters of `{f}` by position here, with the default values; in Python it sees what the call gives"),
                        format!("`@{deco}` di sini mendapat nilai semua parameter `{f}` menurut posisi, termasuk nilai default; di Python ia melihat apa yang diberikan panggilan"),
                    );
                    self.diags.push(w);
                }
            }
        }
        needed
    }

    /// Some class above or below `class` has the method `name` too, or may have it.
    fn has_versions(&self, class: &ClassInfo, name: &Name) -> bool {
        let last = |t: &TypeExpr| if let TypeExprKind::Name { path, .. } = &t.kind { path.last().map(|p| p.name.clone()) } else { None };
        let above = |c: &Name| {
            let (mut found, mut at) = (vec![], Some(c.clone()));
            while let Some(c) = at.take().filter(|c| !found.contains(c)) {
                at = self.classes.get(&c).and_then(|c| c.base.as_ref()).and_then(last);
                found.push(c);
            }
            found
        };
        let Some(own) = class.ty.as_ref().and_then(last) else { return true };
        let has = |c: &Name| self.classes.get(c).is_none_or(|c| c.methods.iter().any(|m| m.name.name == *name));
        above(&own)[1..].iter().any(has) || self.classes.keys().any(|c| *c != own && has(c) && above(c).contains(&own))
    }
}
