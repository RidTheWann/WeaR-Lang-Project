//! Functions, classes, enums, `extend` and `extern`.

use super::*;

struct Header {
    name: Ident,
    generics: Vec<Ident>,
    base: Option<TypeExpr>,
    more: Vec<TypeExpr>,
    unsaid: Vec<(usize, Name)>,
    options: Vec<Arg>,
    is_protocol: bool,
    /// Fields that the header itself names.
    fields: Vec<FieldDef>,
}

fn named_base(span: Span) -> TypeExpr {
    TypeExpr { kind: TypeExprKind::Name { path: vec![Ident { name: "NamedTuple".into(), span }], args: vec![] }, span }
}

impl Parser<'_> {
    // ---------------------------------------------------------- functions

    /// `(a, b: int = 1)`. In a class body the first parameter may be `self`.
    pub(super) fn params(&mut self, in_class: bool) -> P<Vec<Param>> {
        let b = self.open()?;
        let mut out: Vec<Param> = vec![];
        // Behind `*` or `*args`.
        let mut named = false;
        while self.pair(b.0) != Some(self.pos) {
            let wrapper = !self.keep_names && self.nested && !self.in_getattr && out.iter().any(|p| p.star);
            if self.at(Op::StarStar) && wrapper && self.ahead(1).name().is_some() {
                // `*args, **kwargs`: decorators written for Python have it. No call can pass names to a function
                // value, so it is always empty: it is no parameter, and its uses are an empty dict.
                self.mark(self.pos, mark::UNARY);
                self.bump();
                let name = self.decl_name("a parameter", "parameter")?;
                self.kwargs.push(name);
                if self.at(Op::Colon) {
                    self.bump();
                    self.ty()?;
                }
                self.more(b.0);
                if self.pair(b.0) != Some(self.pos) {
                    return self.expected("the end of the parameters", "akhir daftar parameter");
                }
                break;
            }
            if self.at(Op::StarStar) {
                let at = self.span();
                self.mark(self.pos, mark::UNARY);
                self.bump();
                let name = self.decl_name("a parameter", "parameter")?;
                let value = match self.at(Op::Colon) {
                    true => {
                        self.bump();
                        Some(self.ty()?)
                    }
                    false => None,
                };
                let typed = |n: &str, args| TypeExpr { kind: TypeExprKind::Name { path: vec![Ident { name: n.into(), span: at }], args }, span: at };
                let args = value.map_or(vec![], |v| vec![typed("str", vec![]), v]);
                let default = Some(Expr { kind: ExprKind::Dict(vec![]), span: at });
                out.push(Param { name, ty: Some(typed("dict", args)), default, star: false, named: true, rest: true });
                self.more(b.0);
                if self.pair(b.0) != Some(self.pos) {
                    return self.expected("the end of the parameters", "akhir daftar parameter");
                }
                break;
            }
            let star = self.at(Op::Star);
            if star {
                if named {
                    return self.fail(self.span(), "only one parameter can have a `*`", "hanya satu parameter yang boleh memakai `*`");
                }
                let only = self.ahead(1).is(Op::Comma);
                self.mark(self.pos, mark::UNARY);
                self.bump();
                if only {
                    named = true;
                    self.more(b.0);
                    if self.pair(b.0) == Some(self.pos) {
                        return self.expected("a parameter after `*`", "parameter setelah `*`");
                    }
                    continue;
                }
            }
            if self.at(Op::Slash) && !out.is_empty() && !named {
                // `def f(a, /, b)`: here `a` can be given by name too.
                self.bump();
                if !self.more(b.0) {
                    break;
                }
                continue;
            }
            if self.at(Op::Ellipsis) || self.at(Op::Slash) {
                let text = self.word_text(self.pos);
                self.error(
                    self.span(),
                    format!("parameters with `{text}` do not exist"),
                    format!("parameter dengan `{text}` tidak ada"),
                );
                self.help("any number of arguments is written `*args`", "argumen sebanyak apa pun ditulis `*args`");
                return Err(Reported);
            }
            let name = if in_class && out.is_empty() && !star && self.at_kw(Kw::SelfKw) {
                self.in_method = true;
                let span = self.span();
                self.bump_kw();
                Ident { name: "self".into(), span }
            } else {
                self.decl_name("a parameter", "parameter")?
            };
            if self.tok().name().is_some() && !self.tok().first {
                // `int x`
                let second = self.word_text(self.pos);
                let (var, ty) = match is_type_name(&name.name) {
                    true => (&*second, &*name.name), // `int x`
                    false => (&*name.name, &*second), // `x int`
                };
                let (en, id) = (format!("write `{var}: {ty}`"), format!("tulis `{var}: {ty}`"));
                self.error(self.span_of(self.pos - 1).to(self.span()), "a parameter is written `name: type`", "parameter ditulis `nama: tipe`");
                self.help(en, id);
                return Err(Reported);
            }
            let mut ty = if self.at(Op::Colon) {
                self.bump();
                Some(self.ty()?)
            } else {
                None
            };
            if star {
                let path = vec![Ident { name: "list".into(), span: name.span }];
                let args = ty.into_iter().collect();
                ty = Some(TypeExpr { kind: TypeExprKind::Name { path, args }, span: name.span });
                if self.at(Op::Eq) {
                    return self.fail(self.span(), "a `*` parameter has no default value; it is empty then", "parameter `*` tidak punya nilai bawaan; isinya kosong");
                }
            }
            let default = if self.at(Op::Eq) {
                if ty.is_none() {
                    self.mark(self.pos, mark::TIGHT);
                }
                self.bump();
                Some(self.expr()?)
            } else {
                None
            };
            out.push(Param { name, ty, default, star, named, rest: false });
            named |= star;
            if !self.more(b.0) {
                break;
            }
        }
        self.close(b, "`,` or ", "`,` atau ")?;
        Ok(out)
    }

    pub(super) fn check_params(&mut self, params: &[Param]) {
        let mut optional: Option<Span> = None;
        for (i, p) in params.iter().enumerate() {
            if params[..i].iter().any(|q| q.name.name == p.name.name) && &*p.name.name != "_" {
                self.error(
                    p.name.span,
                    format!("the parameter `{}` appears twice", p.name.name),
                    format!("parameter `{}` muncul dua kali", p.name.name),
                );
            }
            if p.star || p.named {
                continue;
            }
            match (&p.default, optional) {
                (Some(_), _) => optional = Some(p.name.span),
                (None, Some(earlier)) => {
                    self.error(
                        p.name.span,
                        "a parameter without a default value cannot follow one that has a default value",
                        "parameter tanpa nilai bawaan tidak boleh berada setelah yang punya nilai bawaan",
                    );
                    self.note(earlier, "this one has a default value", "yang ini punya nilai bawaan");
                    break;
                }
                _ => {}
            }
        }
    }

    /// `def name[T](params) -> R`. `at` is the first token of the whole definition.
    fn signature(&mut self, in_class: bool) -> P<(Ident, Vec<Ident>, Vec<Param>, Option<TypeExpr>)> {
        let outer = self.scope.len() - 1;
        let name = self.plain_name("a function", "fungsi")?;
        if !in_class {
            // The name belongs to the scope around the function, which is not entered yet.
            let scope = self.scope[outer.saturating_sub(1)];
            if self.track || self.words.library(&name.name).is_some() {
                self.binds.insert((scope, name.name.clone()));
            }
        }
        let generics = self.generics()?;
        let params = if self.here(Op::LParen) {
            self.mark(self.pos, mark::POSTFIX);
            self.params(in_class)?
        } else {
            let (fe, fi) = self.found();
            let span = self.after_prev();
            if self.here(Op::Dot) {
                return self.fail(
                    self.span(),
                    "methods are defined inside their class or in an `extend` block",
                    "metode didefinisikan di dalam kelasnya atau di blok `extend` (`perluas`)",
                );
            }
            self.error(span, format!("expected `(` after the function name, found {fe}"), format!("seharusnya `(` setelah nama fungsi, bukan {fi}"));
            self.help(
                format!("a function without parameters is written `def {}():`", name.name),
                format!("fungsi tanpa parameter ditulis `fungsi {}():`", name.name),
            );
            return Err(Reported);
        };
        self.check_params(&params);
        let mut ret = None;
        if self.eat(Op::Arrow) {
            ret = Some(self.ty()?);
        } else if self.here(Op::Colon) && !self.ahead(1).first && self.ahead(2).is(Op::LBrace) && self.ahead(3).first {
            // `f(a): int {`
            self.error(self.span(), "the result type is written with `->`", "tipe hasil ditulis dengan `->`");
            let ty = self.word_text(self.pos + 1);
            self.help(format!("write `-> {ty}`"), format!("tulis `-> {ty}`"));
            self.bump();
            ret = Some(self.ty()?);
        }
        Ok((name, generics, params, ret))
    }

    /// `def` or `async def` stands here.
    pub(super) fn at_def(&self) -> bool {
        self.at_kw(Kw::Def) || self.at_async(Kw::Def)
    }

    /// `async` and the keyword behind it.
    pub(super) fn at_async(&self, kw: Kw) -> bool {
        let next = self.ahead(1);
        self.at_kw(Kw::Async) && next.kw() == Some(kw) && !(self.nl && next.first)
    }

    /// At `def` or `async def`. `at` is the first token of the definition (`@`, `export`, `async` or `def`).
    pub(super) fn func(&mut self, at: usize, export: bool, decorators: Vec<Decorator>, in_class: bool) -> P<FuncDef> {
        let is_async = self.at_kw(Kw::Async);
        if is_async {
            // Behind decorators it starts a line of its own.
            if self.pos != at && self.tok().first {
                self.set_parent(self.pos);
                self.set_anchor(self.pos, at);
            }
            self.bump_kw();
        }
        let def = self.pos;
        // `def` behind decorators or `export` is what the body is indented against.
        if def != at {
            self.set_parent(def);
            self.set_anchor(def, at);
        }
        self.bump_kw();
        let place = self.place();
        self.scopes.insert(def, *self.scope.last().unwrap_or(&MODULE_SCOPE));
        self.scope.push(def);
        self.nested = self.in_func;
        let outer = self.kwargs.len();
        self.in_func = true;
        self.in_lambda = false;
        self.in_async = is_async;
        self.in_loop = false;
        self.in_handler = false;
        let header = self.signature(in_class);
        if header.is_err() {
            self.skip_header(def);
            if in_class {
                self.in_method = true;
            }
        }
        if self.here(Op::FatArrow) {
            self.error(self.span(), "a function body starts with `:` or `{`", "isi fungsi diawali `:` atau `{`");
            self.help("write `def f(x): return x + 1`", "tulis `fungsi f(x): kembalikan x + 1`");
            self.sync(self.pos);
            self.restore(place);
            self.kwargs.truncate(outer);
            return Err(Reported);
        }
        let failed = header.is_err() && !self.at(Op::Colon) && !self.at(Op::LBrace);
        // `throw(1)` calls the parameter `throw`.
        let outside = self.params.len();
        self.params.extend(header.iter().flat_map(|h| &h.2).map(|p| p.name.name.clone()));
        let inside = self.in_getattr;
        self.in_getattr |= in_class && header.as_ref().is_ok_and(|h| &*h.0.name == "__getattr__");
        let body = if failed { Err(Reported) } else { self.block(def) };
        self.in_getattr = inside;
        self.params.truncate(outside);
        let nl = self.nl;
        self.restore(place);
        self.nl = nl;
        self.kwargs.truncate(outer);
        let (name, generics, mut params, ret) = header?;
        let mut body = body?;
        let mut cls = None;
        let is_hook = &*name.name == "__init_subclass__" && !decorators.iter().any(|d| d.path() == "staticmethod");
        if in_class && (is_hook || decorators.iter().any(|d| d.path() == "classmethod")) {
            if params.first().is_none_or(|p| p.star || p.ty.is_some()) {
                self.error(
                    name.span,
                    format!("the class method `{}` needs `cls` as its first parameter", name.name),
                    format!("metode kelas `{}` perlu `cls` sebagai parameter pertama", name.name),
                );
                self.help("`cls` is the class itself; for a function without it write `@static`", "`cls` adalah kelasnya sendiri; untuk fungsi tanpa itu tulis `@static`");
            } else {
                cls = Some(params.remove(0).name);
            }
        }
        let doc = take_doc(&mut body);
        if export && is_async {
            self.error(
                name.span,
                "an exported function cannot be `async`: the host does not wait for it",
                "fungsi yang diekspor tidak boleh `async` (`asinkron`): pemanggil dari luar tidak menunggunya",
            );
            self.help(
                "export a plain function that starts the work with `asyncio.run(...)`",
                "ekspor fungsi biasa yang memulai pekerjaannya dengan `asyncio.run(...)`",
            );
        }
        if export {
            self.fixed_params(&params, "an exported function", "fungsi yang diekspor");
            if let Some(p) = params.iter().find(|p| p.ty.is_none()) {
                let n = &p.name.name;
                self.error(
                    p.name.span,
                    format!("the parameter `{n}` of an exported function needs a type"),
                    format!("parameter `{n}` pada fungsi yang diekspor memerlukan tipe"),
                );
                self.help(format!("for example `{n}: int`"), format!("misalnya `{n}: int`"));
            }
            if let Some(g) = generics.first() {
                self.error(g.span, "an exported function cannot be generic", "fungsi yang diekspor tidak boleh generik");
            }
        }
        Ok(FuncDef { name, generics, params, ret, body: body.into(), export, decorators, cls, is_async, doc, span: self.span_from(at) })
    }

    /// Reports a `*` parameter where the number of arguments must be fixed.
    pub(super) fn fixed_params(&mut self, params: &[Param], en: &str, id: &str) {
        if let Some(p) = params.iter().find(|p| p.star) {
            self.error(p.name.span, format!("{en} cannot have a `*` parameter"), format!("{id} tidak bisa punya parameter `*`"));
            self.help("take a list instead", "terima sebuah list");
        }
        if let Some(p) = params.iter().find(|p| p.rest) {
            self.error(p.name.span, format!("{en} cannot have a `**` parameter"), format!("{id} tidak bisa punya parameter `**`"));
            self.help("write the options with their default values", "tulis pilihannya dengan nilai bawaannya");
        }
    }

    /// `@name`, `@a.b` and `@name(args)` lines before a function or class.
    pub(super) fn decorators(&mut self) -> P<Vec<Decorator>> {
        let mut out = vec![];
        let first = self.pos;
        while self.at(Op::At) {
            let at = self.pos;
            if at != first {
                self.set_parent(at);
                self.set_anchor(at, first);
            }
            // Every line is read like a statement of its own.
            self.item_start = at;
            self.bump();
            if self.at_end() || self.tok().name().is_none() {
                return self.expected("a name after `@`", "nama setelah `@`");
            }
            let expr = self.postfix()?;
            let mut inner = &expr;
            if let ExprKind::Call { callee, .. } = &inner.kind {
                inner = callee;
            }
            while let ExprKind::Attr { obj, optional: false, .. } = &inner.kind {
                inner = obj;
            }
            if !matches!(inner.kind, ExprKind::Name(_)) {
                return self.fail(expr.span, "a decorator is a name, possibly with arguments", "dekorator berupa nama, boleh dengan argumen");
            }
            if !self.tok().first && !self.at_def() {
                return self.expected("the end of the line", "akhir baris");
            }
            let span = expr.span;
            out.push(Decorator { expr, span });
        }
        Ok(out)
    }

    /// A function with everything that may stand before `def`.
    fn method(&mut self, out: &mut Vec<Rc<FuncDef>>) -> P<()> {
        let at = self.pos;
        let decorators = self.decorators()?;
        if self.at_kw(Kw::Export) && self.ahead(1).kw() == Some(Kw::Def) {
            self.error(self.span(), "methods cannot be exported", "metode tidak bisa diekspor");
            self.bump_kw();
        }
        if !self.at_def() {
            return self.expected("`def`", "`def` (`fungsi`)");
        }
        let f = self.func(at, false, decorators, true)?;
        let shape = |f: &FuncDef| (f.name.name.clone(), f.params.len(), f.params.iter().any(|p| p.star));
        if let Some(earlier) = out.iter().find(|m| shape(m) == shape(&f)) {
            let span = earlier.name.span;
            self.error(
                f.name.span,
                format!("the method `{}` is defined twice", f.name.name),
                format!("metode `{}` didefinisikan dua kali", f.name.name),
            );
            self.note(span, "first defined here", "pertama kali didefinisikan di sini");
        }
        out.push(Rc::new(f));
        Ok(())
    }

    fn at_method(&self) -> bool {
        self.at(Op::At) || self.at_def() || (self.at_kw(Kw::Export) && self.ahead(1).kw() == Some(Kw::Def))
    }

    /// Runs `f` with the state of a class body.
    fn members(&mut self, at: usize, commas: bool, f: &mut dyn FnMut(&mut Self) -> P<()>) -> P<()> {
        let place = self.place();
        self.in_method = false;
        self.in_func = false;
        self.in_lambda = false;
        self.in_async = false;
        self.in_loop = false;
        self.in_handler = false;
        let r = self.block_of(at, commas, f);
        self.restore(place);
        r
    }

    /// Text that documents a class: a string that stands alone.
    fn member_doc(&mut self, doc: &mut Option<Doc>, first: bool) -> bool {
        let Tok::Str(s) = self.tok().kind.clone() else { return false };
        if !first {
            self.error(self.span(), "a text can only stand at the start of the body, as documentation", "teks hanya boleh berada di awal isi, sebagai dokumentasi");
        }
        self.bump();
        *doc = Some(clean_doc(&s).into());
        true
    }

    /// `pass` or `...` in a class body.
    fn member_pass(&mut self) -> bool {
        let next = self.ahead(1);
        let alone = next.first || next.is_eof() || next.is(Op::Semi) || next.is(Op::RBrace);
        if alone && (self.at_kw(Kw::Pass) || self.at(Op::Ellipsis)) {
            self.bump_kw();
            return true;
        }
        false
    }

    // ------------------------------------------------- classes and structs

    /// At `class` or `struct`; `start` is the first token of its decorators.
    pub(super) fn class(&mut self, is_struct: bool, start: usize, decorators: Vec<Decorator>) -> P<ClassDef> {
        if start != self.pos {
            self.set_parent(self.pos);
            self.set_anchor(self.pos, start);
        }
        let at = self.bump_kw();
        let what = if is_struct { ("a struct", "struct") } else { ("a class", "kelas") };
        let header = self.class_header(is_struct, what);
        if header.is_err() {
            self.skip_header(at);
            if !self.at(Op::Colon) && !self.at(Op::LBrace) {
                return Err(Reported);
            }
        }
        let (mut fields, mut consts, mut methods, mut doc) = (vec![], vec![], vec![], None);
        let mut first = true;
        let mut inner = vec![];
        self.members(at, false, &mut |p| {
            let was_first = std::mem::replace(&mut first, false);
            if p.member_doc(&mut doc, was_first) || p.member_pass() || p.inner_class(&mut inner)? {
                return Ok(());
            }
            if p.at_method() {
                return p.method(&mut methods);
            }
            p.field(&mut fields, &mut consts)
        })?;
        let Header { name, generics, base, more, unsaid, options, is_protocol, fields: parts } = header?;
        fields.splice(0..0, parts);
        for s in &mut inner {
            let n = match &mut s.kind {
                StmtKind::Class(c) => &mut Rc::make_mut(c).name.name,
                StmtKind::Enum(e) => &mut Rc::make_mut(e).name.name,
                _ => continue,
            };
            *n = format!("{}.{n}", name.name).into();
        }
        self.inner = inner;
        if is_protocol {
            // `def draw(self) -> str: ...` says what other classes must have.
            let is_empty = |m: &FuncDef| m.decorators.is_empty() && m.body.iter().all(|s| matches!(s.kind, StmtKind::Pass));
            for m in methods.iter_mut().filter(|m| is_empty(m)) {
                let span = m.name.span;
                Rc::make_mut(m).decorators.push(Decorator { expr: Expr { kind: ExprKind::Name("abstractmethod".into()), span }, span });
            }
        }
        let mut names: Vec<&Ident> = vec![];
        let mut twice = vec![];
        for n in fields.iter().map(|f: &FieldDef| &f.name).chain(consts.iter().map(|(n, _, _)| n)) {
            match names.iter().find(|m| m.name == n.name) {
                Some(m) => twice.push((n.clone(), m.span)),
                None => names.push(n),
            }
        }
        for (n, earlier) in twice {
            self.error(n.span, format!("the field `{}` is defined twice", n.name), format!("field `{}` didefinisikan dua kali", n.name));
            self.note(earlier, "first defined here", "pertama kali didefinisikan di sini");
        }
        Ok(ClassDef { name, generics, is_struct, base, more, unsaid, options, protocol: is_protocol, fields, consts, methods, decorators, doc, span: self.span_from(at) })
    }

    /// `class _Node:` in the body of `class Stack:` becomes the class `Stack._Node` in front of it.
    fn inner_class(&mut self, out: &mut Vec<Stmt>) -> P<bool> {
        let start = self.pos;
        let mut at = start;
        while self.toks[at].is(Op::At) {
            // The line of a decorator.
            at += 1;
            while !self.toks[at].first && !self.toks[at].is_eof() {
                at = self.pair(at).filter(|p| *p > at).unwrap_or(at) + 1;
            }
        }
        let kind = if at == start { self.statement_keyword() } else { self.toks[at].kw().filter(|k| *k != Kw::Enum) };
        let Some(kind) = kind.filter(|k| matches!(k, Kw::Class | Kw::Struct | Kw::Enum)) else { return Ok(false) };
        let kind = match kind {
            Kw::Enum => StmtKind::Enum(Rc::new(self.enumeration()?)),
            _ => {
                let decorators = if at == start { vec![] } else { self.decorators()? };
                StmtKind::Class(Rc::new(self.class(kind == Kw::Struct, start, decorators)?))
            }
        };
        out.append(&mut self.inner);
        out.push(Stmt { kind, span: self.span_from(start) });
        Ok(true)
    }

    /// `namedtuple("Point", "x y")` or `namedtuple("Point", ["x", "y"], defaults=[0])`. The types of the
    /// fields are type parameters.
    fn named_fields(&self, e: &Expr) -> Option<(Vec<Ident>, Vec<FieldDef>)> {
        let ExprKind::Call { callee, args } = &e.kind else { return None };
        let (ExprKind::Name(f) | ExprKind::Attr { name: Ident { name: f, .. }, .. }) = &callee.kind else { return None };
        if &**f != "namedtuple" || !matches!(args.first()?.value.kind, ExprKind::Str(_)) {
            return None;
        }
        let (mut names, mut defaults) = (None, vec![]);
        for a in &args[1..] {
            match (a.name.as_ref().map(|n| &*n.name), &a.value.kind) {
                (None | Some("field_names"), ExprKind::Str(s)) => {
                    let words = s.split([',', ' ']).filter(|w| !w.is_empty());
                    names = Some(words.map(|w| Ident { name: w.into(), span: a.value.span }).collect::<Vec<_>>());
                }
                (None | Some("field_names"), ExprKind::List(xs) | ExprKind::Tuple(xs)) => {
                    let word = |x: &Expr| match &x.kind {
                        ExprKind::Str(s) => Some(Ident { name: Name::new(s), span: x.span }),
                        _ => None,
                    };
                    names = Some(xs.iter().map(word).collect::<Option<Vec<_>>>()?);
                }
                (Some("defaults"), ExprKind::List(xs) | ExprKind::Tuple(xs)) => defaults = xs.clone(),
                _ => return None,
            }
        }
        let names = names.filter(|n| n.len() >= defaults.len())?;
        let mut defaults = std::iter::repeat_n(None, names.len() - defaults.len()).chain(defaults.into_iter().map(Some));
        let part = |name: Ident| {
            let ty = Ident { name: format!("T_{}", name.name).into(), span: name.span };
            let kind = TypeExprKind::Name { path: vec![ty.clone()], args: vec![] };
            (ty, FieldDef { ty: Some(TypeExpr { kind, span: name.span }), name, default: defaults.next().flatten() })
        };
        Some(names.into_iter().map(part).unzip())
    }

    fn no_field_names(&mut self, span: Span) -> Reported {
        self.error(span, "the names of the fields must stand here", "nama field-fieldnya harus tertulis di sini");
        self.help(
            "write `namedtuple(\"Point\", [\"x\", \"y\"])`, or `class Point(NamedTuple):` with the fields below",
            "tulis `namedtuple(\"Point\", [\"x\", \"y\"])`, atau `class Point(NamedTuple):` dengan field di bawahnya",
        );
        Reported
    }

    /// `Point = namedtuple("Point", "x y")` is a class.
    pub(super) fn named_tuple(&mut self) -> P<Option<ClassDef>> {
        let start = self.pos;
        let call = if self.ahead(2).name().is_some_and(|n| &**n == "collections") { 4 } else { 2 };
        if self.tok().name().is_none() || !self.ahead(1).is(Op::Eq) || self.ahead(call).name().is_none_or(|n| &**n != "namedtuple") {
            return Ok(None);
        }
        let name = self.decl_name("a class", "kelas")?;
        self.bump();
        let e = self.expr()?;
        let Some((generics, fields)) = self.named_fields(&e).filter(|_| self.at_end()) else {
            return Err(self.no_field_names(e.span));
        };
        let base = named_base(e.span);
        Ok(Some(ClassDef {
            name,
            generics,
            is_struct: false,
            base: Some(base),
            more: vec![],
            unsaid: vec![],
            options: vec![],
            protocol: false,
            fields,
            consts: vec![],
            methods: vec![],
            decorators: vec![],
            doc: None,
            span: self.span_from(start),
        }))
    }

    fn class_header(&mut self, is_struct: bool, what: (&str, &str)) -> P<Header> {
        let name = self.decl_name(what.0, what.1)?;
        let mut generics = self.generics()?;
        let mut base: Option<TypeExpr> = None;
        let (mut fields, mut options, mut more, mut unsaid) = (vec![], vec![], vec![], vec![]);
        let mut is_protocol = false;
        if self.here(Op::LParen) {
            self.mark(self.pos, mark::POSTFIX);
            let b = self.open()?;
            // `class Point(namedtuple("Point", "x y")):`
            let call = if self.tok().name().is_some_and(|n| &**n == "collections") { 2 } else { 0 };
            if self.ahead(call).name().is_some_and(|n| &**n == "namedtuple") && self.ahead(call + 1).is(Op::LParen) {
                let e = self.expr()?;
                let Some((types, parts)) = self.named_fields(&e) else { return Err(self.no_field_names(e.span)) };
                generics.extend(types);
                fields = parts;
                base = Some(named_base(e.span));
                self.more(b.0);
            }
            while self.pair(b.0) != Some(self.pos) {
                if self.tok().word().is_some() && self.ahead(1).is(Op::Colon) {
                    self.error(self.span(), "fields are defined in the body", "field didefinisikan di dalam tubuhnya");
                    let field = self.word_text(self.pos);
                    self.help(
                        format!("write `{field}: ...` on its own line in the block; the constructor follows from the fields"),
                        format!("tulis `{field}: ...` di barisnya sendiri di dalam blok; konstruktor dibuat dari field-field itu"),
                    );
                    self.pos = self.pair(b.0).map_or(self.pos, |c| c + 1);
                    return Err(Reported);
                }
                if self.tok().word().is_some_and(|w| &**w == "metaclass") && self.ahead(1).is(Op::Eq) {
                    // `metaclass=ABCMeta` says nothing that `@abstractmethod` does not say.
                    let name = self.plain_name("an option", "opsi")?;
                    self.bump();
                    let value = self.expr()?;
                    let last = match &value.kind {
                        ExprKind::Name(n) => n,
                        ExprKind::Attr { name, .. } => &name.name,
                        _ => &name.name,
                    };
                    if !matches!(&**last, "ABCMeta" | "type" | "EnumMeta" | "EnumType") {
                        options.push(Arg { name: Some(name), value });
                    }
                    if !self.more(b.0) {
                        break;
                    }
                    continue;
                }
                if base.is_some() && self.tok().word().is_some() && self.ahead(1).is(Op::Eq) {
                    let name = self.plain_name("an option", "opsi")?;
                    self.bump();
                    options.push(Arg { name: Some(name), value: self.expr()? });
                    if !self.more(b.0) {
                        break;
                    }
                    continue;
                }
                let mut ty = self.ty()?;
                if let TypeExprKind::Name { path, args } = &ty.kind {
                    // Python's way to say what needs no word here.
                    let vars = args.iter().map(|a| match &a.kind {
                        TypeExprKind::Name { path, args } if path.len() == 1 && args.is_empty() => Some(path[0].clone()),
                        _ => None,
                    });
                    let last = &*path[path.len() - 1].name;
                    is_protocol |= last == "Protocol";
                    let skip = match last {
                        "object" | "ABC" => args.is_empty(),
                        "Generic" | "Protocol" => match vars.collect::<Option<Vec<_>>>() {
                            Some(v) => {
                                generics.extend(v);
                                true
                            }
                            None => false,
                        },
                        _ => false,
                    };
                    if skip {
                        if last != "object" {
                            unsaid.push((base.iter().len() + more.len(), last.into()));
                        }
                        if !self.more(b.0) {
                            break;
                        }
                        continue;
                    }
                }
                if is_struct && base.is_none() {
                    self.error(ty.span, "a struct cannot inherit", "struct tidak bisa mewarisi");
                    self.help("use `class` for inheritance, or put the other struct into a field", "pakai `class` (`kelas`) untuk pewarisan, atau simpan struct lain sebagai field");
                }
                // `class Color(str, Enum)`: the text is the value of the member.
                let last = |t: &TypeExpr| match &t.kind {
                    TypeExprKind::Name { path, .. } => path.last().map(|n| n.name.clone()),
                    _ => None,
                };
                let of = base.as_ref().and_then(last).and_then(|n| match &*n {
                    "str" | "teks" | "string" => Some("str"),
                    "int" | "bulat" => Some("int"),
                    _ => None,
                });
                if let (Some("Enum"), Some(value)) = (last(&ty).as_deref(), of) {
                    let both = Ident { name: format!("{value} Enum").into(), span: ty.span };
                    base = None;
                    ty.kind = TypeExprKind::Name { path: vec![both], args: vec![] };
                }
                match base {
                    Some(_) if !is_struct => more.push(ty),
                    _ => base = Some(ty),
                }
                if !self.more(b.0) {
                    break;
                }
            }
            self.close(b, "", "")?;
        } else if self.tok().word().is_some_and(|w| matches!(&**w, "extends" | "implements")) && !self.broke() {
            let word = self.word_text(self.pos);
            let parent = self.ahead(1).word().cloned().unwrap_or_else(|| "Base".into());
            self.error(self.span(), format!("`{word}` is not used here"), format!("`{word}` tidak dipakai di sini"));
            self.help(format!("write `class {}({parent})`", name.name), format!("tulis `kelas {}({parent})`", name.name));
            return Err(Reported);
        }
        Ok(Header { name, generics, base, more, unsaid, options, is_protocol, fields })
    }

    /// `x: int = 0`, `x = 0` or `const X = 0` in a class body.
    fn field(&mut self, fields: &mut Vec<FieldDef>, consts: &mut Vec<(Ident, Option<TypeExpr>, Expr)>) -> P<()> {
        let is_name = |t: &Token| t.name().is_some() && !t.first;
        let mut constant = false;
        if (self.at_kw(Kw::Const) || self.at_kw(Kw::Var)) && is_name(self.ahead(1)) {
            constant = self.at_kw(Kw::Const);
            self.bump_kw();
        } else if self.tok().hard_kw().is_some() {
            let (fe, fi) = self.found();
            self.error(self.span(), format!("{fe} cannot stand in a class body"), format!("{fi} tidak boleh berada di isi kelas"));
            self.help(
                "a class body contains fields (`x: int = 0`), constants and methods",
                "isi kelas terdiri dari field (`x: int = 0`), konstanta, dan metode",
            );
            return Err(Reported);
        }
        let name = self.plain_name("a field", "field")?;
        if !constant && self.here(Op::Comma) {
            return self.several_fields(name, fields);
        }
        let ty = if self.eat(Op::Colon) { Some(self.ty()?) } else { None };
        let mut default = None;
        if self.eat(Op::Eq) {
            if self.at_end() {
                return self.expected("a value after `=`", "nilai setelah `=`");
            }
            default = Some(self.expr()?);
            if self.here(Op::Eq) && ty.is_none() && !constant {
                return self.same_fields(name, default.take(), fields);
            }
        }
        // Python's `LIMIT: Final = 10` and `LIMIT: Final[int] = 10`
        let mut ty = ty;
        if let Some(TypeExpr { kind: TypeExprKind::Name { path, args }, .. }) = &mut ty {
            if &*path[path.len() - 1].name == "Final" && args.len() <= 1 && default.is_some() {
                constant = true;
                ty = args.pop();
            }
        }
        if constant {
            match default {
                Some(value) => consts.push((name, ty, value)),
                None => {
                    return self.fail(name.span, "a constant needs a value", "konstanta memerlukan nilai");
                }
            }
            return Ok(());
        }
        if ty.is_none() && default.is_none() {
            if self.here(Op::LParen) {
                self.error(name.span, "methods are defined with `def`", "metode didefinisikan dengan `def` (`fungsi`)");
                let constructor = matches!(&*name.name, "constructor" | "konstruktor" | "init" | "__construct");
                let f = if constructor { "__init__" } else { &*name.name };
                self.help(format!("write `def {f}(self, ...):`"), format!("tulis `fungsi {f}(diri, ...):`"));
            } else if self.is_test(self.pos - 1) {
                // Says where it stands.
                self.pos -= 1;
                self.test()?;
            } else if !self.at_end() && self.report_habit(self.pos - 1) {
                // `public x: int`
            } else if !self.at_end() {
                return self.expected("`:` or `=` after the name of the field", "`:` atau `=` setelah nama field");
            } else {
                let n = &name.name;
                self.error(name.span, format!("the field `{n}` needs a type or a value"), format!("field `{n}` memerlukan tipe atau nilai"));
                self.help(format!("for example `{n}: int`"), format!("misalnya `{n}: int`"));
            }
            return Err(Reported);
        }
        let mut ty = ty;
        ty.iter_mut().for_each(|t| super::stmt::special_dict(t, default.as_ref()));
        fields.push(FieldDef { name, ty, default });
        Ok(())
    }

    /// `low = high = 0` in a class body, where `first` has been read: every further name gets the value of the first one.
    fn same_fields(&mut self, first: Ident, second: Option<Expr>, fields: &mut Vec<FieldDef>) -> P<()> {
        let mut parts: Vec<Expr> = second.into_iter().collect();
        while self.eat(Op::Eq) {
            parts.push(self.expr()?);
        }
        let Some(value) = parts.pop() else { return Ok(()) };
        let simple = matches!(value.kind, ExprKind::Int(_) | ExprKind::Float(_) | ExprKind::Str(_) | ExprKind::Bool(_) | ExprKind::None);
        let same = if simple { value.clone() } else { Expr { kind: ExprKind::Name(first.name.clone()), span: Span { lo: value.span.hi, ..value.span } } };
        fields.push(FieldDef { name: first, ty: None, default: Some(value) });
        for p in parts {
            let ExprKind::Name(n) = &p.kind else {
                self.error(p.span, "only names of fields can stand before this `=`", "sebelum `=` ini hanya boleh ada nama field");
                return Err(Reported);
            };
            fields.push(FieldDef { name: Ident { name: n.clone(), span: p.span }, ty: None, default: Some(same.clone()) });
        }
        Ok(())
    }

    /// `low, high = 0, 10` in a class body
    fn several_fields(&mut self, first: Ident, fields: &mut Vec<FieldDef>) -> P<()> {
        let at = first.span;
        let mut names = vec![first];
        while self.eat(Op::Comma) {
            names.push(self.plain_name("a field", "field")?);
        }
        if !self.eat(Op::Eq) {
            return self.expected("`=` after the names", "`=` setelah nama-nama itu");
        }
        let mut values = vec![self.expr()?];
        while self.eat(Op::Comma) {
            values.push(self.expr()?);
        }
        if names.len() != values.len() {
            let (n, m) = (names.len(), values.len());
            self.error(at, format!("{n} names, but {m} value{}", if m == 1 { "" } else { "s" }), format!("{n} nama, tetapi {m} nilai"));
            self.help("in a class body write every value behind the `=`", "di isi kelas tulis setiap nilai di belakang `=`");
            return Err(Reported);
        }
        fields.extend(names.into_iter().zip(values).map(|(name, v)| FieldDef { name, ty: None, default: Some(v) }));
        Ok(())
    }

    // --------------------------------------------------------------- enums

    /// At `enum`.
    pub(super) fn enumeration(&mut self) -> P<EnumDef> {
        let at = self.bump_kw();
        let header = self.decl_name("an enum", "enum").and_then(|n| Ok((n, self.generics()?)));
        if header.is_err() {
            self.skip_header(at);
            if !self.at(Op::Colon) && !self.at(Op::LBrace) {
                return Err(Reported);
            }
        }
        let (mut variants, mut methods, mut doc): (Vec<VariantDef>, _, _) = (vec![], vec![], None);
        let mut first = true;
        self.members(at, true, &mut |p| {
            let was_first = std::mem::replace(&mut first, false);
            if p.member_doc(&mut doc, was_first) || p.member_pass() {
                return Ok(());
            }
            if p.at_method() {
                return p.method(&mut methods);
            }
            let v = p.variant()?;
            if let Some(earlier) = variants.iter().find(|w| w.name.name == v.name.name) {
                let span = earlier.name.span;
                p.error(
                    v.name.span,
                    format!("the variant `{}` is defined twice", v.name.name),
                    format!("varian `{}` didefinisikan dua kali", v.name.name),
                );
                p.note(span, "first defined here", "pertama kali didefinisikan di sini");
            }
            variants.push(v);
            Ok(())
        })?;
        let (name, generics) = header?;
        if variants.is_empty() && !self.diags.iter().any(Diag::is_error) {
            self.error(name.span, "an enum needs at least one variant", "enum memerlukan paling sedikit satu varian");
        }
        Ok(EnumDef { name, generics, variants, methods, doc, span: self.span_from(at) })
    }

    /// `Circle(r: float)`, `Pair(int, int)` or `Empty`.
    fn variant(&mut self) -> P<VariantDef> {
        if self.at_kw(Kw::Case) && self.ahead(1).name().is_some() && !self.ahead(1).first {
            self.error(self.span(), "variants are written without `case`", "varian ditulis tanpa `case` (`kasus`)");
            self.bump_kw();
        }
        let name = self.decl_name("a variant", "varian")?;
        let mut fields: Vec<(Option<Ident>, TypeExpr)> = vec![];
        if self.here(Op::LParen) {
            self.mark(self.pos, mark::POSTFIX);
            let b = self.open()?;
            while self.pair(b.0) != Some(self.pos) {
                let field = if self.tok().word().is_some() && self.ahead(1).is(Op::Colon) {
                    let n = self.plain_name("a field", "field")?;
                    self.bump();
                    Some(n)
                } else {
                    None
                };
                if let Some(n) = &field {
                    if fields.iter().flat_map(|f| &f.0).any(|m| m.name == n.name) {
                        self.error(n.span, format!("the field `{}` appears twice", n.name), format!("field `{}` muncul dua kali", n.name));
                    }
                }
                fields.push((field, self.ty()?));
                if self.at(Op::Eq) {
                    return self.fail(self.span(), "fields of a variant have no default value", "field varian tidak punya nilai bawaan");
                }
                if !self.more(b.0) {
                    break;
                }
            }
            self.close(b, "`,` or ", "`,` atau ")?;
        }
        if self.here(Op::Eq) {
            self.error(self.span(), "variants have no explicit value", "varian tidak punya nilai eksplisit");
            self.help(
                "`int(e)` counts from 0 in the order of definition; add a method for other numbers",
                "`int(e)` dihitung dari 0 menurut urutan definisi; tambahkan metode untuk angka lain",
            );
            return Err(Reported);
        }
        if self.here(Op::Colon) {
            self.error(self.span(), "fields of a variant stand in parentheses", "field varian ditulis dalam tanda kurung");
            self.help(format!("write `{}(x: int)`", name.name), format!("tulis `{}(x: int)`", name.name));
            return Err(Reported);
        }
        Ok(VariantDef { name, fields, also: vec![] })
    }

    // -------------------------------------------------------------- extend

    /// At `extend`.
    pub(super) fn extension(&mut self) -> P<ExtendDef> {
        let at = self.bump_kw();
        let ty = self.ty();
        if ty.is_err() {
            self.skip_header(at);
            if !self.at(Op::Colon) && !self.at(Op::LBrace) {
                return Err(Reported);
            }
        }
        let mut methods = vec![];
        let mut doc = None;
        let mut first = true;
        self.members(at, false, &mut |p| {
            let was_first = std::mem::replace(&mut first, false);
            if p.member_doc(&mut doc, was_first) || p.member_pass() {
                return Ok(());
            }
            if p.at_method() {
                return p.method(&mut methods);
            }
            if p.tok().kind == Tok::Bad {
                return Err(Reported);
            }
            p.error(p.span(), "an `extend` block contains only methods", "blok `extend` (`perluas`) hanya berisi metode");
            p.help("new fields can only be added in the class itself", "field baru hanya bisa ditambahkan di kelasnya sendiri");
            Err(Reported)
        })?;
        Ok(ExtendDef { ty: ty?, methods, span: self.span_from(at) })
    }

    // -------------------------------------------------------------- extern

    /// `extern c def f(a: int) -> int = "symbol"`, at `extern`.
    pub(super) fn external(&mut self) -> P<ExternDef> {
        let at = self.bump_kw();
        let mut world = None;
        if !self.at_kw(Kw::Def) {
            let word = self.tok().word().cloned();
            match word.as_deref() {
                Some("c") => world = Some(false),
                Some("js") => world = Some(true),
                None => {
                    return self.expected("`c`, `js` or `def`", "`c`, `js`, atau `def` (`fungsi`)");
                }
                Some(w) => {
                    self.error(self.span(), format!("there is no foreign world `{w}`"), format!("dunia luar `{w}` tidak dikenal"));
                    self.help("write `extern c def ...` or `extern js def ...`", "tulis `luar c fungsi ...` atau `luar js fungsi ...`");
                }
            }
            self.bump();
        }
        if !self.at_kw(Kw::Def) || self.broke() {
            return self.expected("`def`", "`def` (`fungsi`)");
        }
        self.bump_kw();
        let name = self.decl_name("a function", "fungsi")?;
        if self.here(Op::LBracket) {
            return self.fail(self.span(), "a foreign function cannot be generic", "fungsi luar tidak boleh generik");
        }
        if !self.here(Op::LParen) {
            return self.expected("`(`", "`(`");
        }
        self.mark(self.pos, mark::POSTFIX);
        // The parameters are not visible anywhere, but must not hide library names either.
        let def = self.pos;
        self.scopes.insert(def, *self.scope.last().unwrap_or(&MODULE_SCOPE));
        self.scope.push(def);
        let params = self.params(false)?;
        self.scope.pop();
        self.check_params(&params);
        self.fixed_params(&params, "a foreign function", "fungsi luar");
        for p in params.iter().filter(|p| p.ty.is_none()) {
            let n = &p.name.name;
            self.error(
                p.name.span,
                format!("the parameter `{n}` of a foreign function needs a type"),
                format!("parameter `{n}` pada fungsi luar memerlukan tipe"),
            );
        }
        let ret = if self.eat(Op::Arrow) { Some(self.ty()?) } else { None };
        let (mut c, mut js) = (None, None);
        if self.here(Op::Eq) {
            self.bump();
            let Tok::Str(s) = self.tok().kind.clone() else {
                return self.expected("the foreign name as a string", "nama luar sebagai string");
            };
            match world {
                Some(true) => js = Some(s.to_string()),
                Some(false) => c = Some(s.to_string()),
                None => {
                    self.error(self.span(), "it is not clear whether this is a C or a JavaScript name", "tidak jelas apakah ini nama C atau JavaScript");
                    self.help(
                        "write `extern c def` or `extern js def`, or give both in a block: `c \"...\"` and `js \"...\"`",
                        "tulis `luar c fungsi` atau `luar js fungsi`, atau berikan keduanya dalam blok: `c \"...\"` dan `js \"...\"`",
                    );
                }
            }
            self.strings_text();
        } else if self.here(Op::Colon) || self.here(Op::LBrace) {
            if let Some(js) = world {
                let w = if js { "js" } else { "c" };
                self.error(
                    self.span(),
                    format!("`extern {w} def` has no body"),
                    format!("`extern {w} def` tidak punya isi"),
                );
                self.help("the foreign name follows as `= \"name\"`", "nama luarnya ditulis sebagai `= \"nama\"`");
            }
            self.members(at, false, &mut |p| {
                if p.member_pass() {
                    return Ok(());
                }
                let slot = match p.tok().word().map(|w| &**w) {
                    Some("c") => &mut c,
                    Some("js") => &mut js,
                    _ => return p.expected("`c \"...\"` or `js \"...\"`", "`c \"...\"` atau `js \"...\"`"),
                };
                let at = p.bump();
                p.eat(Op::Eq);
                let Tok::Str(s) = p.tok().kind.clone() else {
                    return p.expected("the foreign name as a string", "nama luar sebagai string");
                };
                p.strings_text();
                if slot.replace(s.to_string()).is_some() {
                    return p.fail(p.span_of(at), "this name is given twice", "nama ini diberikan dua kali");
                }
                Ok(())
            })?;
            if c.is_none() && js.is_none() && !self.diags.iter().any(Diag::is_error) {
                self.error(name.span, "this foreign function has no implementation", "fungsi luar ini tidak punya implementasi");
                self.help("add `c \"symbol\"` or `js \"expression\"`", "tambahkan `c \"simbol\"` atau `js \"ekspresi\"`");
            }
        } else {
            match world {
                Some(true) => js = Some(format!("globalThis.{}", name.name)),
                Some(false) => c = Some(name.name.to_string()),
                None => {
                    self.error(name.span, "it is not said where this function comes from", "asal fungsi ini tidak disebutkan");
                    self.help(
                        "write `extern c def` or `extern js def`, or add a block with `c \"...\"` and `js \"...\"`",
                        "tulis `luar c fungsi` atau `luar js fungsi`, atau tambahkan blok berisi `c \"...\"` dan `js \"...\"`",
                    );
                }
            }
        }
        Ok(ExternDef { name, params, ret, c, js, span: self.span_from(at) })
    }

    /// Moves over one string token.
    fn strings_text(&mut self) {
        if matches!(self.tok().kind, Tok::Str(_)) {
            self.bump();
        }
    }
}

/// Removes a leading documentation string from a function body.
pub(super) fn take_doc(body: &mut Block) -> Option<Doc> {
    let Some(Stmt { kind: StmtKind::Expr(Expr { kind: ExprKind::Str(s), .. }), .. }) = body.first() else {
        return None;
    };
    let doc = clean_doc(s);
    body.remove(0);
    Some(doc.into())
}

/// Drops the indentation that the lines of a documentation string share.
fn clean_doc(s: &str) -> String {
    let lines: Vec<&str> = s.lines().collect();
    let indent = lines
        .iter()
        .skip(1)
        .filter(|l| !l.trim().is_empty())
        .map(|l| l.len() - l.trim_start_matches([' ', '\t']).len())
        .min()
        .unwrap_or(0);
    let mut out: Vec<&str> = vec![];
    for (i, l) in lines.iter().enumerate() {
        out.push(if i == 0 { l.trim() } else { l.get(indent..).unwrap_or("").trim_end() });
    }
    while out.last().is_some_and(|l| l.is_empty()) {
        out.pop();
    }
    while out.first().is_some_and(|l| l.is_empty()) {
        out.remove(0);
    }
    out.join("\n")
}

/// Names of types that stand in front of a variable in other languages.
fn is_type_name(w: &str) -> bool {
    let id = dialect::find("id").and_then(|d| d.library_canonical(w));
    matches!(id.unwrap_or(w), "int" | "float" | "str" | "bool" | "list" | "dict" | "set" | "string" | "double" | "char" | "void" | "long")
}
