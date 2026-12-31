//! Several base classes. The classes a class is made from get an order (C3, the one of Python): `D` in
//! `class D(A, B)` is looked up in `D`, `A`, `B` and what is above them.
//!
//! Objects have one line of fields and `super()` goes up one line of classes, so `D` gets a line of its
//! own: `D -> A' -> B`. `A'` is a link: a class with the methods and fields of `A` that has the next class
//! of the order as its base class. Its methods are compiled for objects of `D`, so no value ever has a link
//! as its type, and a class with one base class needs none.

use crate::check::is_super;
use crate::decls::*;
use crate::scan::{self, Name};
use crate::ty::DeclId;
use std::collections::{HashMap, HashSet};
use wear_syntax::ast::*;
use wear_syntax::diag::Diag;
use wear_syntax::source::Span;

#[derive(Clone, Copy)]
pub struct Link {
    /// The class whose methods and fields these are.
    pub of: DeclId,
    /// The class that needs them.
    pub class: DeclId,
}

/// A class in the order of Python.
#[derive(Clone, PartialEq)]
pub enum Above {
    Class(DeclId),
    /// `ABC`, `object`
    Python(&'static str),
}

/// Python's order: every class before its base classes, base classes in the order of the program.
fn merge<T: Clone + PartialEq>(mut lines: Vec<Vec<T>>) -> Option<Vec<T>> {
    let mut out = vec![];
    loop {
        lines.retain(|l| !l.is_empty());
        if lines.is_empty() {
            return Some(out);
        }
        let next = lines.iter().map(|l| &l[0]).find(|c| !lines.iter().any(|l| l[1..].contains(c)))?.clone();
        out.push(next.clone());
        lines.iter_mut().for_each(|l| l.retain(|c| *c != next));
    }
}

/// `name` in every `super().name`; `super(A, self)` can begin anywhere, so it gives an empty name.
fn super_names(b: &Block, out: &mut Vec<Name>) {
    fn expr(e: &Expr, out: &mut Vec<Name>) {
        match &e.kind {
            ExprKind::Attr { obj, name, .. } if is_super(obj) => out.push(name.name.clone()),
            ExprKind::Call { callee, args } if args.len() == 2 && matches!(&callee.kind, ExprKind::Name(n) if &**n == "super") => out.push("".into()),
            ExprKind::Lambda { body: LambdaBody::Block(b), .. } => super_names(b, out),
            _ => {}
        }
        scan::each_child(e, &mut |c| expr(c, out));
    }
    for s in b {
        scan::stmt_exprs(s).into_iter().for_each(|e| expr(e, out));
        scan::child_blocks(s).into_iter().for_each(|b| super_names(b, out));
    }
}

impl<'a> Decls<'a> {
    /// The class that a link stands for, else the class itself.
    pub fn real(&self, d: DeclId) -> DeclId {
        self.ty(d).link.map_or(d, |l| l.of)
    }

    /// `d` stands beside another base class of some class.
    pub fn has_links(&self, d: DeclId) -> bool {
        self.ty(d).children.iter().any(|c| self.ty(*c).link.is_some_and(|l| l.of == d))
    }

    /// `d` is `base` or inherits from it.
    pub fn is_a(&self, d: DeclId, base: DeclId) -> bool {
        std::iter::successors(Some(d), |d| self.ty(*d).base_decl).any(|c| c == base || self.real(c) == base)
    }

    /// The classes nearest to `a` and `b` that inherit from both.
    pub fn below_both(&self, a: DeclId, b: DeclId) -> Vec<DeclId> {
        let (mut out, mut todo, mut seen) = (vec![], self.real_children(a), HashSet::new());
        while let Some(c) = todo.pop() {
            if !seen.insert(c) {
                continue;
            }
            match self.is_a(c, b) {
                true => out.push(c),
                false => todo.extend(self.real_children(c)),
            }
        }
        let all = out.clone();
        out.retain(|c| !all.iter().any(|d| d != c && self.is_a(*c, *d)));
        out
    }

    /// The classes below `d` whose objects have a version of `a` of their own. Generic ones are left out: which
    /// types their objects have is not known here.
    pub fn other_lines(&self, d: DeclId, a: DeclId) -> Vec<DeclId> {
        let a = self.real(a);
        let links = self.types.iter().filter_map(|t| t.link.filter(|l| l.of == a));
        links.map(|l| l.class).filter(|c| *c != d && self.is_a(*c, d) && self.ty(*c).generics.is_empty()).collect()
    }

    /// Direct subclasses, without links.
    pub fn real_children(&self, d: DeclId) -> Vec<DeclId> {
        let mut out = vec![];
        for c in &self.ty(d).children {
            let found = if self.ty(*c).link.is_some() { self.real_children(*c) } else { vec![*c] };
            found.into_iter().for_each(|c| if !out.contains(&c) { out.push(c) });
        }
        out
    }

    /// `C.__mro__`: what `line` says, with the classes of Python's library that mean nothing here.
    pub fn python_line(&self, d: DeclId) -> Vec<Above> {
        let t = self.ty(d);
        let lib = |names: &[&'static str]| names.iter().chain(&["object"]).map(|n| Above::Python(n)).collect::<Vec<_>>();
        let root = &*t.name == "Error" && t.module == crate::modules::PRELUDE;
        if root {
            return lib(&["Exception", "BaseException"]);
        }
        let mut bases: Vec<Vec<Above>> = t.direct.iter().map(|(b, _)| self.python_line(*b)).collect();
        let is_generic = !t.generics.is_empty() && !t.unsaid.iter().any(|u| &*u.1 == "Generic" || &*u.1 == "Protocol");
        let last = is_generic.then(|| (bases.len(), Name::from("Generic")));
        for (i, n) in t.unsaid.iter().chain(&last).rev() {
            let line = match &**n {
                "ABC" => lib(&["ABC"]),
                "Protocol" => lib(&["Protocol", "Generic"]),
                _ => lib(&["Generic"]),
            };
            bases.insert((*i).min(bases.len()), line);
        }
        if bases.is_empty() {
            bases.push(lib(&[]));
        }
        let first = bases.iter().map(|b| b[0].clone()).collect();
        [Above::Class(d)].into_iter().chain(merge(bases.into_iter().chain([first]).collect()).unwrap_or_default()).collect()
    }

    /// Gives the class its base classes and the order in which they are searched. The result: its links.
    pub fn inherit(&mut self, d: DeclId, bases: &[DeclId], span: Span, diags: &mut Vec<Diag>) -> Vec<DeclId> {
        let above = |s: &Self| {
            let lines = bases.iter().map(|b| s.ty(*b).line.clone()).chain([bases.to_vec()]).collect();
            merge(lines)
        };
        let found = if bases.len() > 1 { above(self) } else { bases.first().map(|b| self.ty(*b).line.clone()) };
        let Some(order) = found else {
            self.report_order(d, bases, span, diags);
            let t = &mut self.types[d.0 as usize];
            t.direct.truncate(1);
            return self.inherit(d, &bases[..1.min(bases.len())], span, diags);
        };
        let (links, first) = self.split(d, bases, &order);
        if let Some(e) = self.error_class.filter(|e| links.contains(e)) {
            self.report_error_class(d, e, &order, span, diags);
            // Goes on with the order that works, so that its fields and methods are not missing, too.
            let (errors, mut bases): (Vec<_>, Vec<_>) = bases.iter().partition(|b| self.ty(**b).line.contains(&e));
            if bases.is_empty() || bases.iter().chain(&errors).eq(self.ty(d).direct.iter().map(|b| &b.0)) {
                bases = errors[..1].to_vec();
            } else {
                bases.extend(errors);
            }
            let direct = &self.ty(d).direct;
            let direct = bases.iter().filter_map(|b| direct.iter().find(|x| x.0 == *b).cloned()).collect();
            self.types[d.0 as usize].direct = direct;
            return self.inherit(d, &bases, span, diags);
        }
        self.types[d.0 as usize].line = [d].into_iter().chain(order).collect();
        let mut made = vec![];
        let mut above = first;
        for x in links.iter().rev() {
            let l = self.link(Link { of: *x, class: d }, above);
            made.push(l);
            above = l;
        }
        self.types[d.0 as usize].base_decl = Some(above);
        self.types[above.0 as usize].children.push(d);
        made
    }

    /// Which classes of the order become links, and the class that `d` then really inherits from.
    fn split(&self, d: DeclId, bases: &[DeclId], order: &[DeclId]) -> (Vec<DeclId>, DeclId) {
        // The first base class keeps its line if nothing finds another method than in the order of Python.
        // An object that can be raised has the memory of an `Error` first.
        let keeps = self.error_class.and_then(|e| order.iter().copied().find(|c| self.ty(*c).line.contains(&e)));
        let first = keeps.unwrap_or(bases[0]);
        let line = &self.ty(first).line;
        let rest: Vec<DeclId> = order.iter().copied().filter(|c| !line.contains(c)).collect();
        let short: Vec<DeclId> = rest.iter().chain(line).copied().collect();
        // The fields of data classes stand in the order of Python, last base class first.
        let data = rest.iter().any(|c| self.ty(*c).methods.contains_key("__is_data"));
        if rest.is_empty() || (!data || keeps.is_some()) && self.same_methods(d, order, &short) {
            return (rest, first);
        }
        let order = self.before_error(d, order).unwrap_or_else(|| order.to_vec());
        let at = (0..order.len()).find(|i| self.ty(order[*i]).line == order[*i..]).unwrap_or(order.len() - 1);
        (order[..at].to_vec(), order[at])
    }

    /// `class Lost(NetError, Tag)`: Python searches `Tag` after `Exception`. The same order with `Tag` before it, as far
    /// up as every name still means the same, so that few classes are copied.
    fn before_error(&self, d: DeclId, order: &[DeclId]) -> Option<Vec<DeclId>> {
        let at = order.iter().position(|c| Some(*c) == self.error_class)?;
        let (line, behind) = order.split_at(at + 1);
        if behind.is_empty() {
            return None;
        }
        (0..=at).map(|i| [&line[..i], behind, &line[i..]].concat()).find(|new| self.same_methods(d, order, new))
    }

    /// Every name means the same in both orders of the classes above `d`.
    fn same_methods(&self, d: DeclId, a: &[DeclId], b: &[DeclId]) -> bool {
        let has = |c: DeclId, n: &Name| {
            let t = self.ty(c);
            t.methods.contains_key(n)
                || t.consts.iter().any(|c| c.0 == *n)
                || t.fields.iter().chain(&t.defaults).any(|f| f.name == *n && f.default.is_some())
        };
        let find = |line: &[DeclId], n: &Name| line.iter().copied().find(|c| has(*c, n));
        let mut names: HashSet<&Name> = HashSet::new();
        for t in a.iter().map(|c| self.ty(*c)) {
            names.extend(t.methods.keys().chain(t.consts.iter().map(|c| &c.0)).chain(t.fields.iter().chain(&t.defaults).map(|f| &f.name)));
        }
        if names.into_iter().any(|n| !has(d, n) && find(a, n) != find(b, n)) {
            return false;
        }
        // `super().m()` goes on after the class that says it.
        let mut from = vec![(d, 0, 0)];
        from.extend(a.iter().enumerate().map(|(i, c)| (*c, i + 1, b.iter().position(|x| x == c).map_or(0, |p| p + 1))));
        from.into_iter().all(|(c, i, j)| {
            let mut names = vec![];
            for f in &self.ty(c).method_list {
                super_names(&self.func(*f).def.body, &mut names);
            }
            names.iter().all(|n| !n.is_empty() && find(&a[i..], n) == find(&b[j..], n))
        })
    }

    fn link(&mut self, link: Link, above: DeclId) -> DeclId {
        let id = DeclId(self.types.len() as u32);
        let (t, class) = (self.ty(link.of), self.ty(link.class));
        let copy = TypeDecl {
            kind: TypeKind::Class,
            module: t.module,
            name: t.name.clone(),
            span: t.span,
            // Its own and those of the class, which tell the types of the classes above.
            generics: t.generics.iter().cloned().chain(class.generics.iter().map(|g| format!("{g}'").into())).collect(),
            base: None,
            more: &[],
            unsaid: &[],
            direct: vec![],
            base_decl: Some(above),
            line: vec![],
            link: Some(link),
            fields: t.fields.iter().chain(&t.defaults).cloned().collect(),
            defaults: vec![],
            consts: t.consts.clone(),
            methods: HashMap::new(),
            implied: HashMap::new(),
            method_list: vec![],
            variants: &[],
            children: vec![],
            frozen: t.frozen,
        };
        let methods = t.method_list.clone();
        self.types.push(copy);
        for f in methods {
            let old = self.func(f);
            let new = FnDecl { module: old.module, owner: FnOwner::Type(id), def: old.def, is_static: old.is_static, marks: old.marks.clone(), is_std: old.is_std, nested: None };
            let (name, f) = (new.key(), FnId(self.fns.len() as u32));
            self.fns.push(new);
            let t = &mut self.types[id.0 as usize];
            t.methods.entry(name).or_default().push(f);
            t.method_list.push(f);
        }
        self.types[above.0 as usize].children.push(id);
        self.types[link.of.0 as usize].children.push(id);
        id
    }

    /// `class Lost(NetError, Tag)`, where `Tag` has a method that Python finds in `Exception` first.
    fn report_error_class(&self, d: DeclId, error: DeclId, order: &[DeclId], span: Span, diags: &mut Vec<Diag>) {
        let Some(behind) = order.iter().skip_while(|c| **c != error).nth(1) else { return };
        // The class that wrote it so may be one above `d`.
        let both = |c: &DeclId| self.ty(*c).line.contains(&error) && self.ty(*c).line.contains(behind);
        let class = order.iter().copied().filter(both).last().unwrap_or(d);
        let direct = |with: DeclId| self.ty(class).direct.iter().map(|b| b.0).find(|b| self.ty(*b).line.contains(&with)).unwrap_or(with);
        let [first, last, class] = [direct(*behind), direct(error), class].map(|c| if c == error { "Exception" } else { &*self.ty(c).name });
        diags.push(
            Diag::error(
                span,
                format!("`{first}` must stand before the exception class `{last}` in the base classes of `{class}`"),
                format!("`{first}` harus ditulis sebelum kelas eksepsi `{last}` di antara kelas induk `{class}`"),
            )
            .help(
                format!("`{first}` has a method that `Exception` has, too; behind `{last}` it would never be called"),
                format!("`{first}` punya metode yang juga dimiliki `Exception`; di belakang `{last}` metode itu tidak pernah dipanggil"),
            ),
        );
    }

    fn report_order(&self, d: DeclId, bases: &[DeclId], span: Span, diags: &mut Vec<Diag>) {
        let name = |d: DeclId| &self.ty(d).name;
        let class = name(d);
        let pairs = || bases.iter().enumerate().flat_map(|(i, a)| bases[i + 1..].iter().map(move |b| (*a, *b)));
        let twice = pairs().find(|(a, b)| a == b);
        let wrong = pairs().find(|(a, b)| self.ty(*b).line.contains(a));
        diags.push(match (twice, wrong) {
            (Some((a, _)), _) => Diag::error(
                span,
                format!("`{}` is a base class of `{class}` twice", name(a)),
                format!("`{}` menjadi kelas induk `{class}` dua kali", name(a)),
            ),
            (_, Some((a, b))) => {
                let (a, b) = (name(a), name(b));
                Diag::error(
                    span,
                    format!("`{b}` inherits from `{a}`, so it must stand before `{a}` here"),
                    format!("`{b}` mewarisi `{a}`, jadi harus ditulis sebelum `{a}` di sini"),
                )
                .help(format!("`{b}` has everything that `{a}` has: leave `{a}` out"), format!("`{b}` sudah punya semua yang dimiliki `{a}`: hapus `{a}`"))
            }
            _ => Diag::error(
                span,
                format!("the base classes of `{class}` ask for different orders"),
                format!("kelas-kelas induk `{class}` meminta urutan yang berbeda"),
            )
            .help(
                "name common base classes in the same order in every class",
                "tulis kelas induk yang sama dengan urutan yang sama di setiap kelas",
            ),
        });
    }
}
