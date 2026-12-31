//! Named arguments for a function that another process calls. A function value takes its arguments by position, so
//! in modules that use `multiprocessing` or `concurrent.futures` the names go into a function around it:
//!
//! ```text
//! ex.submit(f, 1, *t, b=n)                    =>   ex.submit(lambda x, y, v: f(x, *y, b=v), 1, t, n)
//! ex.submit(shop.price, 1, tax=n)             =>   ex.submit(lambda o, x, v: o.price(x, tax=v), shop, 1, n)
//! Process(target=f, args=t, kwargs={"b": 2})  =>   Process(target=lambda y, v: f(*y, b=v), args=(t, 2))
//! ```
//!
//! Arguments in a list, `args=[1, "a"]`, become a tuple, for they may have different types.

use super::*;

impl Pass<'_> {
    pub(super) fn task_expr(&mut self, e: &mut Expr) {
        let ExprKind::Call { callee, args } = &mut e.kind else { return };
        let (called, of_module) = match &callee.kind {
            ExprKind::Attr { obj, name, .. } => (name.name.clone(), matches!(&obj.kind, ExprKind::Name(n) if matches!(self.own.get(n), Some(What::StdModule)))),
            ExprKind::Name(n) => match self.own.get(n) {
                Some(What::Std(real)) => (real.clone(), true),
                _ => return,
            },
            _ => return,
        };
        // A method of the program with this name.
        if !of_module && self.is_own_method(&called) {
            return;
        }
        let by_name = |args: &[Arg], n: &str| args.iter().position(|a| a.name.as_ref().is_some_and(|m| &*m.name == n));
        // Where the arguments for a function are: by name, or else at this place.
        let given = match (&*called, of_module) {
            ("Process", true) => Some(("args", 3)),
            ("apply" | "apply_async", false) => Some(("args", 1)),
            ("Pool" | "ThreadPool", true) => Some(("initargs", 2)),
            ("ProcessPoolExecutor" | "ThreadPoolExecutor", true) => Some(("initargs", 3)),
            _ => None,
        };
        if let Some(i) = given.and_then(|(n, i)| by_name(args, n).or_else(|| by_place(args, i))) {
            let x = &mut args[i].value;
            match &mut x.kind {
                ExprKind::List(xs) if !xs.iter().any(is_star) => x.kind = ExprKind::Tuple(std::mem::take(xs)),
                _ => {}
            }
        }
        match (&*called, of_module) {
            ("submit", false) if args.iter().any(|a| a.name.is_some()) && args[0].name.is_none() && !is_star(&args[0].value) => {
                let (named, places): (Vec<Arg>, Vec<Arg>) = std::mem::take(args).into_iter().partition(|a| a.name.is_some());
                let mut places = places.into_iter().map(|a| a.value);
                let Some(f) = places.next() else { return };
                let (f, values) = self.with_names(f, places.collect(), named);
                *args = std::iter::once(f).chain(values).map(|value| Arg { name: None, value }).collect();
            }
            ("Process", true) => {
                let (Some(target), Some(names)) = (by_name(args, "target"), by_name(args, "kwargs")) else { return };
                self.names_in_dict(args, target, by_name(args, "args"), names);
            }
            ("apply" | "apply_async", false) if args.first().is_some_and(|a| a.name.is_none()) => {
                let dict = by_place(args, 2).filter(|i| matches!(args[*i].value.kind, ExprKind::Dict(_)));
                let Some(names) = by_name(args, "kwds").or(dict) else { return };
                self.names_in_dict(args, 0, by_name(args, "args").or_else(|| by_place(args, 1)), names);
            }
            _ => {}
        }
    }

    fn is_own_method(&self, name: &Name) -> bool {
        let has = |c: &ClassDef| c.methods.iter().any(|m| m.name.name == *name);
        let mut others = self.mods.iter().filter(|m| !m.is_std).flat_map(|m| &m.ast.body);
        self.classes.values().any(|c| has(c)) || others.any(|s| matches!(&s.kind, StmtKind::Class(c) if has(c)))
    }

    /// `f`, the tuple of its arguments and the dict of the named ones are arguments of the same call.
    fn names_in_dict(&mut self, args: &mut Vec<Arg>, f: usize, given: Option<usize>, names: usize) {
        let dict = args[names].value.clone();
        let named = |(k, v): &(Option<Expr>, Expr)| match k {
            Some(Expr { kind: ExprKind::Str(n), span }) => Some(Arg { name: Some(ident(n.clone(), *span)), value: v.clone() }),
            _ => None,
        };
        let entries: Option<Vec<Arg>> = match &dict.kind {
            ExprKind::Dict(entries) => entries.iter().map(named).collect(),
            ExprKind::Call { callee, args } if matches!(&callee.kind, ExprKind::Name(n) if &**n == "dict") && args.iter().all(|a| a.name.is_some()) => Some(args.clone()),
            _ => None,
        };
        let Some(entries) = entries else {
            self.error(
                dict.span,
                "the names of the arguments must be known here",
                "nama argumennya harus diketahui di sini",
                ("write them out: `{\"name\": value}`", "tulis langsung: `{\"nama\": nilai}`"),
            );
            return;
        };
        if entries.is_empty() {
            args.remove(names);
            return;
        }
        let values = match given.map(|i| args[i].value.clone()) {
            None => vec![],
            Some(Expr { kind: ExprKind::Tuple(xs) | ExprKind::List(xs), .. }) => xs,
            Some(t) => {
                let span = t.span;
                vec![Expr { kind: ExprKind::Star(Box::new(t)), span }]
            }
        };
        let (new, values) = self.with_names(args[f].value.clone(), values, entries);
        args[f].value = new;
        let tuple = Expr { kind: ExprKind::Tuple(values), span: dict.span };
        match given {
            Some(i) => {
                args[i].value = tuple;
                args.remove(names);
            }
            None => args[names] = Arg { name: Some(ident("args", dict.span)), value: tuple },
        }
    }

    /// A function that calls `f` and gets everything by position, and what it gets.
    fn with_names(&mut self, f: Expr, places: Vec<Expr>, named: Vec<Arg>) -> (Expr, Vec<Expr>) {
        let span = f.span;
        let mut params = vec![];
        let mut values = vec![];
        let mut keep = |x: Expr| {
            self.count += 1;
            let n: Name = format!("task.{}", self.count).into();
            let at = x.span;
            params.push(param(n.clone(), None, at));
            values.push(x);
            name(&n, at)
        };
        let callee = match f.kind {
            ExprKind::Attr { obj, name, optional } if !matches!(&obj.kind, ExprKind::Name(n) if self.own.get(n).is_some_and(|w| !matches!(w, What::Value))) => {
                Expr { kind: ExprKind::Attr { obj: Box::new(keep(*obj)), name, optional }, span }
            }
            _ => f,
        };
        let mut args = vec![];
        for x in places {
            let at = x.span;
            let value = match x.kind {
                ExprKind::Star(x) => Expr { kind: ExprKind::Star(Box::new(keep(*x))), span: at },
                _ => keep(x),
            };
            args.push(Arg { name: None, value });
        }
        for a in named {
            args.push(Arg { name: a.name, value: keep(a.value) });
        }
        let body = Expr { kind: ExprKind::Call { callee: Box::new(callee), args }, span };
        (Expr { kind: ExprKind::Lambda { params, body: LambdaBody::Expr(Box::new(body)) }, span }, values)
    }
}

fn by_place(args: &[Arg], i: usize) -> Option<usize> {
    (args.len() > i && args[..=i].iter().all(|a| a.name.is_none())).then_some(i)
}

fn is_star(e: &Expr) -> bool {
    matches!(e.kind, ExprKind::Star(_))
}
