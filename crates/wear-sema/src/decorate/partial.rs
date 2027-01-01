//! `functools.partial`. The compiler has to know which parameters are left, so the call is replaced:
//!
//! ```text
//! hi = partial(greet, "Hi")    =>   def hi(name, end="!"): return greet("Hi", name, end=end)
//! map(partial(add, n), xs)     =>   map((lambda a: lambda y: add(a, y))(n), xs)
//! return partial(f, n)         =>   return partial1(f, n)
//!                                   def partial1(g, a):
//!                                       def partial2(*x, **names): return g(a, *x, **names)
//!                                       return partial2
//! ```
//!
//! The first form is for a name that gets no other value. The last one is for a function that is not known here, and for
//! one that can be called in several ways.

use super::*;

/// What is written instead of a `partial(...)`.
struct Rest {
    params: Vec<Param>,
    /// A lambda cannot have these parameters.
    def: bool,
    call: Expr,
    /// Arguments that are evaluated where `partial` stands, under new names.
    given: Vec<(Name, Expr)>,
}

impl Pass<'_> {
    fn is_partial(&self, callee: &Expr) -> bool {
        match &callee.kind {
            ExprKind::Name(n) => matches!(self.own.get(n), Some(What::Std(real)) if &**real == "partial"),
            ExprKind::Attr { obj, name, .. } => {
                &*name.name == "partial" && matches!(&obj.kind, ExprKind::Name(n) if matches!(self.own.get(n), Some(What::StdModule)))
            }
            _ => false,
        }
    }

    /// The body of a function or module: `name = partial(...)` becomes the definition of a function.
    pub(super) fn partial_defs(&mut self, params: &[Param], b: &mut Block, top: bool) {
        let mut next = 0;
        while next < b.len() {
            let at = next;
            next += 1;
            let StmtKind::Assign { targets, value } = &b[at].kind else { continue };
            let ([Expr { kind: ExprKind::Name(target), span }], ExprKind::Call { callee, args }) = (&targets[..], &value.kind) else { continue };
            let (target, name_at) = (target.clone(), *span);
            let known = params.iter().any(|p| p.name.name == target) || self.scopes.last().is_some_and(|s| s.contains_key(&target));
            if known || !self.is_partial(callee) || scan::mentions(value, &target) || !crate::named_lambdas::has_one_value(b, &target) {
                continue;
            }
            let (args, span) = (args.clone(), b[at].span);
            let Some(r) = self.rest(&args, value.span, false) else { continue };
            // A lambda gets a variable of its own in front of the function.
            let stays = !matches!(args[0].value.kind, ExprKind::Lambda { .. });
            if stays && r.params.iter().any(|p| scan::mentions(&args[0].value, &p.name.name)) {
                continue;
            }
            let mut f = method(&target, r.params, None, vec![stmt(StmtKind::Return(Some(r.call)), span)], name_at);
            if let Some(f) = Rc::get_mut(&mut f) {
                f.span = span;
            }
            if top {
                self.own.insert(target.clone(), What::Func);
            }
            if let Some(s) = self.scopes.last_mut() {
                s.insert(target, f.clone());
            }
            b[at].kind = StmtKind::Func(f);
            next += r.given.len();
            let given = r.given.into_iter().map(|(n, value)| stmt(StmtKind::Assign { targets: vec![name(&n, value.span)], value }, span));
            b.splice(at..at, given.collect::<Vec<_>>());
        }
    }

    pub(super) fn partial_expr(&mut self, e: &mut Expr) {
        let ExprKind::Call { callee, args } = &mut e.kind else { return };
        // `partial(f, 1)(2)` is `f(1, 2)`.
        if let ExprKind::Call { callee: inner, args: first } = &mut callee.kind {
            if self.is_partial(inner) && !first.is_empty() && first[0].name.is_none() {
                let mut all: Vec<Arg> = std::mem::take(first);
                let f = all.remove(0).value;
                all.retain(|a| a.name.as_ref().is_none_or(|n| !args.iter().any(|b| b.name.as_ref().is_some_and(|m| m.name == n.name))));
                let at = all.iter().position(|a| a.name.is_some()).unwrap_or(all.len());
                let (by_place, by_name): (Vec<_>, Vec<_>) = std::mem::take(args).into_iter().partition(|a| a.name.is_none());
                all.splice(at..at, by_place);
                all.extend(by_name);
                **callee = f;
                *args = all;
                return;
            }
        }
        if !self.is_partial(callee) {
            return;
        }
        // The place of a lambda belongs to the lambda.
        let used = match args.first().map(|f| &f.value) {
            Some(f) if matches!(f.kind, ExprKind::Name(_) | ExprKind::Attr { .. }) => f.span,
            _ => Span { hi: callee.span.lo + 1, ..callee.span },
        };
        let (span, places) = (e.span, (callee.span, used));
        let Some(r) = self.rest(args, span, true) else { return };
        if r.def {
            *e = self.maker(r, places, span);
            return;
        }
        let lambda = |params: Vec<Param>, body: Expr| Expr { kind: ExprKind::Lambda { params, body: LambdaBody::Expr(Box::new(body)) }, span };
        let inner = lambda(r.params, r.call);
        *e = if r.given.is_empty() {
            inner
        } else {
            let (names, values): (Vec<_>, Vec<_>) = r.given.into_iter().unzip();
            call(lambda(names.into_iter().map(|n| param(n, None, span)).collect(), inner), values, span)
        };
    }

    /// A call of a new function that makes the one with the parameters that are left. The checker tells closures apart by
    /// their places, so the inner function has the place `at` and its use the place `used`.
    fn maker(&mut self, r: Rest, (at, used): (Span, Span), span: Span) -> Expr {
        let mut new = || {
            self.count += 1;
            format!("partial{}{}", crate::rebind::MARK, self.count)
        };
        let (outer, inner) = (new(), new());
        let (names, values): (Vec<_>, Vec<_>) = r.given.into_iter().unzip();
        let back = |x: Expr| vec![stmt(StmtKind::Return(Some(x)), used)];
        let mut body = vec![stmt(StmtKind::Func(method(&inner, r.params, None, back(r.call), at)), at)];
        body.extend(back(name(&inner, used)));
        let params = names.into_iter().map(|n| param(n, None, span)).collect();
        self.makers.push(stmt(StmtKind::Func(method(&outer, params, None, body, span)), span));
        call(name(&outer, span), values, span)
    }

    /// The name stands for the same function everywhere in the module.
    fn is_fixed(&self, path: &str) -> bool {
        let first = path.split('.').next().unwrap_or(path);
        let value = matches!(self.own.get(first), Some(What::Value));
        !value && first != "self" && !self.is_local(first)
    }

    fn is_local(&self, n: &str) -> bool {
        self.locals.iter().any(|l| l.contains(n))
    }

    /// The parameters that are left, and the whole call. A lambda gets only those it needs.
    fn rest(&mut self, args: &[Arg], span: Span, lambda: bool) -> Option<Rest> {
        let Some(Arg { name: None, value: f }) = args.first() else {
            self.error(span, "`partial` needs a function", "`partial` memerlukan fungsi", ("for example `partial(f, 1)`", "misalnya `partial(f, 1)`"));
            return None;
        };
        let mut given = vec![];
        let mut whole = vec![];
        let path = Decorator { expr: f.clone(), span }.path();
        let mut callee = f.clone();
        let starred = args[1..].iter().any(|a| matches!(a.value.kind, ExprKind::Star(_)) || is_names(a));
        let count = args[1..].iter().filter(|a| a.name.is_none()).count();
        let builtin = !path.is_empty() && !self.own.contains_key(path.as_str()) && !path.contains('.') && self.is_fixed(&path);
        // `partial(max, 3)(x)` compares two values, `partial(max, 3, 4)` any number of them, `partial(max, [3, 4])` has all.
        let compares = builtin && count > 0 && matches!(path.as_str(), "max" | "min");
        let is_list = |a: &Arg| a.name.is_none() && matches!(a.value.kind, ExprKind::List(_) | ExprKind::ListComp { .. } | ExprKind::GenExp { .. } | ExprKind::Set(_));
        let known = match () {
            _ if starred => None,
            _ if compares && count == 1 && args[1..].iter().any(is_list) => Some(vec![]),
            _ if compares => Some(vec![Param { star: count > 1, ..param("x", None, span) }]),
            _ => self.parameters(f, count),
        };
        let known = known.unwrap_or_else(|| {
            let x = param("x", None, span);
            let print = matches!(path.as_str(), "print" | "cetak");
            // Builtin functions are used for one thing at a time: `map(partial(int, base=2), texts)`.
            if builtin && !starred && !print {
                return vec![x];
            }
            let names = Param { name: ident("names", span), ty: Some(named_type("dict", span)), default: Some(Expr { kind: ExprKind::Dict(vec![]), span }), star: false, named: true, rest: true };
            let text = |n: &str, d: &str| {
                let default = Some(Expr { kind: ExprKind::Str(d.into()), span });
                Param { name: ident(n, span), ty: None, default, star: false, named: true, rest: false }
            };
            let rest = Param { star: true, ..x };
            match builtin {
                true if print => vec![rest, text("sep", " "), text("end", "\n")],
                true => vec![rest],
                false => vec![rest, names],
            }
        });
        let several = known.iter().any(|p| p.default.is_some() || p.star || p.named || p.rest);
        let def = lambda && several;
        // A lambda in a maker sees only what it is given.
        let lambda = lambda && !several;
        if path.is_empty() || matches!(f.kind, ExprKind::Call { .. }) || def && !self.is_fixed(&path) {
            self.count += 1;
            let n: Name = format!("partial.{}", self.count).into();
            callee = name(&n, f.span);
            given.push((n, f.clone()));
        }
        for a in &args[1..] {
            let mut keep = |x: &Expr| match x.kind {
                ExprKind::Int(_) | ExprKind::Float(_) | ExprKind::Str(_) | ExprKind::Bool(_) | ExprKind::None => x.clone(),
                _ => {
                    self.count += 1;
                    let n: Name = format!("partial.{}", self.count).into();
                    given.push((n.clone(), x.clone()));
                    name(&n, x.span)
                }
            };
            let value = match &a.value.kind {
                ExprKind::Star(x) => Expr { kind: ExprKind::Star(Box::new(keep(x))), span: a.value.span },
                _ => keep(&a.value),
            };
            whole.push(Arg { name: a.name.clone(), value });
        }
        let named = |n: &Name| args.iter().any(|a| a.name.as_ref().is_some_and(|m| m.name == *n));
        let mut params: Vec<Param> = vec![];
        let mut by_name = false;
        let first_named = whole.iter().position(|a| a.name.is_some()).unwrap_or(whole.len());
        let mut places = vec![];
        let mut again = vec![];
        for p in known {
            if named(&p.name.name) {
                by_name = true;
                // `hi("Bob", punct=".")` still gives it another value.
                if let (false, Some(a)) = (lambda, whole.iter_mut().find(|a| a.name.as_ref().is_some_and(|n| n.name == p.name.name))) {
                    let given = std::mem::replace(&mut a.value, name(&p.name.name, span));
                    again.push(Param { default: Some(given), named: true, name: p.name.clone(), ..param("", None, span) });
                }
                continue;
            }
            if p.rest {
                // Functions inside others get names only if the program needs it, see `ParseOptions::keep_names`.
                let dropped = params.iter().any(|p| p.star) && (def || !self.locals.is_empty()) && !self.keep_names;
                self.drops_names |= dropped;
                if !dropped {
                    whole.push(Arg { name: Some(ident("**", span)), value: name(&p.name.name, span) });
                    params.push(p);
                }
                continue;
            }
            let simple = |d: &Expr| matches!(d.kind, ExprKind::Int(_) | ExprKind::Float(_) | ExprKind::Str(_) | ExprKind::Bool(_) | ExprKind::None);
            // Without the parameter the function uses its own default.
            if p.default.as_ref().is_some_and(|d| lambda || !simple(d)) {
                by_name = true;
                continue;
            }
            let own = format!("{}.", p.name.name);
            let value = name(if lambda { &own } else { &p.name.name }, span);
            match (p.star, p.named || by_name) {
                (true, _) => places.push(Arg { name: None, value: Expr { kind: ExprKind::Star(Box::new(value)), span } }),
                (_, true) => whole.push(Arg { name: Some(p.name.clone()), value }),
                _ => places.push(Arg { name: None, value }),
            }
            let shown = ident(if lambda { own.into() } else { p.name.name.clone() }, span);
            params.push(Param { name: shown, ty: None, default: p.default, star: p.star, named: !lambda && (p.named || by_name), rest: p.rest });
        }
        params.extend(again);
        whole.splice(first_named..first_named, places);
        if let ExprKind::Lambda { params, .. } = &f.kind {
            by_place(&mut whole, params);
        }
        let call = Expr { kind: ExprKind::Call { callee: Box::new(callee), args: whole }, span };
        Some(Rest { params, def, call, given })
    }

    /// The parameters of a function or class after the first `count` ones, if its definition is known.
    fn parameters(&self, f: &Expr, count: usize) -> Option<Vec<Param>> {
        let path = Decorator { expr: f.clone(), span: f.span }.path();
        let skip = |ps: &[Param]| -> Option<Vec<Param>> {
            let place = |p: &&Param| !p.named && !p.star;
            let mut rest: Vec<Param> = ps.iter().filter(place).skip(count).cloned().collect();
            if count > ps.iter().filter(place).count() && !ps.iter().any(|p| p.star) {
                return None;
            }
            rest.extend(ps.iter().filter(|p| p.star).cloned());
            rest.extend(ps.iter().filter(|p| p.named).cloned());
            Some(rest)
        };
        if let ExprKind::Lambda { params, .. } = &f.kind {
            return skip(params);
        }
        if let Target::Func(f, ..) = self.target(&Decorator { expr: f.clone(), span: f.span }) {
            return skip(&f.params);
        }
        let last = path.rsplit('.').next().unwrap_or(&path);
        let of_class = |c: &ClassDef| match c.methods.iter().find(|m| &*m.name.name == "__init__") {
            Some(m) => skip(&m.params[1.min(m.params.len())..]),
            None if c.base.is_none() => {
                let fields = c.fields.iter().map(|f| Param { default: f.default.clone(), ..param(f.name.name.clone(), None, f.name.span) });
                skip(&fields.collect::<Vec<_>>())
            }
            None => None,
        };
        let first = path.split('.').next()?;
        let module = match self.own.get(first) {
            // `partial(self.move, 1)`: a method, if only one class has it.
            _ if first == "self" => {
                let mut found = self.classes.values().flat_map(|c| &c.methods).filter(|m| &*m.name.name == last);
                let one = found.next()?;
                return if found.next().is_some() { None } else { skip(&one.params[1.min(one.params.len())..]) };
            }
            Some(What::Class) => return self.classes.get(last).and_then(|c| of_class(c)),
            Some(What::From(m, _) | What::Module(m)) => Some(*m),
            Some(What::Std(_) | What::StdModule) => None,
            Some(_) => return None,
            None => Some(crate::modules::PRELUDE),
        };
        let mods = match module {
            Some(m) => &self.mods[m.0 as usize..=m.0 as usize],
            None => &self.mods[..],
        };
        let mut all = mods.iter().filter(|m| module.is_some() || m.is_std).flat_map(|m| &m.ast.body);
        all.find_map(|s| match &s.kind {
            StmtKind::Func(f) if &*f.name.name == last => skip(&f.params),
            StmtKind::Class(c) if &*c.name.name == last => of_class(c),
            _ => None,
        })
    }
}

/// `**options` in a call
pub(super) fn is_names(a: &Arg) -> bool {
    a.name.as_ref().is_some_and(|n| &*n.name == "**")
}

/// The arguments for a lambda with the parameters `params` in their order: a function in a variable takes no names.
/// They stay as they are if one is missing.
fn by_place(args: &mut Vec<Arg>, params: &[Param]) {
    let first_named = args.iter().position(|a| a.name.is_some()).unwrap_or(args.len());
    let at = |(i, p): (usize, &Param)| match i < first_named {
        true => Some(i),
        false => args.iter().position(|a| a.name.as_ref().is_some_and(|n| n.name == p.name.name)),
    };
    let order: Option<Vec<usize>> = params.iter().enumerate().map(at).collect();
    let star = |a: &Arg| matches!(a.value.kind, ExprKind::Star(_)) || is_names(a);
    let simple = params.iter().all(|p| !p.star && !p.rest && !p.named) && args.len() == params.len() && !args.iter().any(star);
    if let (true, Some(order)) = (simple, order) {
        *args = order.into_iter().map(|i| Arg { name: None, value: args[i].value.clone() }).collect();
    }
}
