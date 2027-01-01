//! Type annotations.

use super::*;

impl Parser<'_> {
    /// `T`, `T?`, `list[T]`, `(A, B)`, `fn(A) -> B`, `weak C`, `T | None`, `"T"`
    pub(super) fn ty(&mut self) -> P<TypeExpr> {
        let start = self.pos;
        let first = self.ty_postfix()?;
        if !self.here(Op::Pipe) {
            return Ok(first);
        }
        let mut parts = vec![first];
        while self.eat(Op::Pipe) {
            parts.push(self.ty_postfix()?);
        }
        let span = self.span_from(start);
        let is_none = |t: &TypeExpr| matches!(&t.kind, TypeExprKind::Name { path, .. } if &*path[0].name == "none");
        let count = parts.len();
        if parts.iter().filter(|t| !is_none(t)).count() != 1 {
            // Sema decides whether the annotation can be ignored.
            let path = vec![Ident { name: "Union".into(), span }];
            return Ok(TypeExpr { kind: TypeExprKind::Name { path, args: parts }, span });
        }
        parts.retain(|t| !is_none(t));
        let one = parts.remove(0);
        if count == 1 || matches!(one.kind, TypeExprKind::Optional(_)) {
            return Ok(one);
        }
        Ok(TypeExpr { kind: TypeExprKind::Optional(Box::new(one)), span })
    }

    fn ty_postfix(&mut self) -> P<TypeExpr> {
        self.enter()?;
        let start = self.pos;
        let mut t = self.ty_base()?;
        loop {
            if self.here(Op::Question) || self.here(Op::Coalesce) {
                // `T??` is `T?`.
                self.mark(self.pos, mark::POSTFIX);
                self.bump();
                if !matches!(t.kind, TypeExprKind::Optional(_)) {
                    t = TypeExpr { kind: TypeExprKind::Optional(Box::new(t)), span: self.span_from(start) };
                }
            } else if self.here(Op::Lt) {
                let name = self.word_text(self.pos - 1);
                self.error(self.span(), "type arguments are written in `[ ]`", "argumen tipe ditulis di dalam `[ ]`");
                self.help(format!("write `{name}[...]`"), format!("tulis `{name}[...]`"));
                return Err(Reported);
            } else if self.here(Op::LBracket) && self.ahead(1).is(Op::RBracket) {
                self.error(self.span(), "a list type is written `list[T]`", "tipe list ditulis `list[T]`");
                return Err(Reported);
            } else {
                break;
            }
        }
        self.leave();
        Ok(t)
    }

    fn ty_base(&mut self) -> P<TypeExpr> {
        let start = self.pos;
        if self.at(Op::LParen) {
            let mut items = self.ty_list("`,` or ", "`,` atau ")?;
            let comma = self.toks[self.pos - 2].is(Op::Comma);
            let span = self.span_from(start);
            return match items.pop() {
                None => self.fail(span, "a tuple type needs at least one element", "tipe tuple memerlukan paling sedikit satu elemen"),
                Some(one) if items.is_empty() && !comma => Ok(one),
                Some(last) => {
                    items.push(last);
                    Ok(TypeExpr { kind: TypeExprKind::Tuple(items), span })
                }
            };
        }
        if self.at(Op::LBracket) {
            self.error(self.span(), "a list type is written `list[T]`", "tipe list ditulis `list[T]`");
            return Err(Reported);
        }
        if self.broke() {
            return self.expected("a type", "tipe");
        }
        if matches!(self.tok().kind, Tok::Str(_)) {
            return self.quoted_ty();
        }
        let next = self.ahead(1);
        match self.tok().kw() {
            Some(Kw::Fn) if next.is(Op::LParen) => {
                self.bump_kw();
                self.mark(self.pos, mark::POSTFIX);
                let params = self.ty_list("`,` or ", "`,` atau ")?;
                let ret = if self.eat(Op::Arrow) { Some(Box::new(self.ty()?)) } else { None };
                return Ok(TypeExpr { kind: TypeExprKind::Func { params, ret }, span: self.span_from(start) });
            }
            Some(Kw::Weak) if !next.first && (next.name().is_some() || next.is(Op::LParen)) => {
                self.bump_kw();
                self.enter()?;
                let t = self.ty_base()?;
                self.leave();
                return Ok(TypeExpr { kind: TypeExprKind::Weak(Box::new(t)), span: self.span_from(start) });
            }
            Some(Kw::None) => {
                let span = self.span();
                self.bump_kw();
                let path = vec![Ident { name: "none".into(), span }];
                return Ok(TypeExpr { kind: TypeExprKind::Name { path, args: vec![] }, span });
            }
            _ => {}
        }
        let Some(name) = self.tok().name().cloned() else {
            return self.expected("a type", "tipe");
        };
        self.use_name(self.pos);
        let span = self.span();
        self.bump();
        let mut path = vec![Ident { name: self.canonical(&name), span }];
        while self.here(Op::Dot) {
            self.bump();
            let Some(name) = self.tok().word().cloned() else {
                return self.expected("a name after `.`", "nama setelah `.`");
            };
            // Behind a dot the name belongs to the module, so the first part is not an alias either.
            if path.len() == 1 {
                path[0].name = self.word_text(start).into();
            }
            path.push(Ident { name, span: self.span() });
            self.bump();
        }
        let mut args = vec![];
        let word = path[path.len() - 1].name.clone();
        if &*word == "Callable" && self.here(Op::LBracket) {
            return self.callable(path, start);
        }
        if &*word == "Literal" && self.here(Op::LBracket) {
            return self.literal(start);
        }
        if &*word == "Annotated" && self.here(Op::LBracket) {
            // `Annotated[float, "meters"]` is the first of them.
            self.mark(self.pos, mark::POSTFIX);
            let b = self.open()?;
            let t = self.ty()?;
            while self.more(b.0) && self.pair(b.0) != Some(self.pos) {
                self.expr()?;
            }
            self.close(b, "", "")?;
            return Ok(TypeExpr { span: self.span_from(start), ..t });
        }
        if matches!(&*path[path.len() - 1].name, "tuple" | "Tuple") && self.here(Op::LBracket) {
            let close = self.pair(self.pos).unwrap_or(0);
            if close > self.pos + 3 && self.toks[close - 1].is(Op::Ellipsis) && self.toks[close - 2].is(Op::Comma) {
                // `tuple[int, ...]`: nobody knows the length yet.
                self.mark(self.pos, mark::POSTFIX);
                let b = self.open()?;
                let of = self.ty()?;
                if self.pos != close - 2 {
                    return self.expected("`, ...]` after the type", "`, ...]` setelah tipenya");
                }
                self.pos = close;
                self.close(b, "", "")?;
                let path = vec![Ident { name: "__Tuple".into(), span: path[0].span }];
                return Ok(TypeExpr { kind: TypeExprKind::Name { path, args: vec![of] }, span: self.span_from(start) });
            }
        }
        if self.here(Op::LBracket) && !self.ahead(1).is(Op::RBracket) {
            self.mark(self.pos, mark::POSTFIX);
            args = self.ty_list("`,` or ", "`,` atau ")?;
        }
        Ok(TypeExpr { kind: TypeExprKind::Name { path, args }, span: self.span_from(start) })
    }

    /// `Literal["r", "w"]` is a `str`.
    fn literal(&mut self, start: usize) -> P<TypeExpr> {
        self.mark(self.pos, mark::POSTFIX);
        let b = self.open()?;
        let mut names = vec![];
        let mut or_none = false;
        while self.pair(b.0) != Some(self.pos) {
            let e = self.expr()?;
            match &e.kind {
                ExprKind::Str(_) => names.push("str"),
                ExprKind::Int(_) | ExprKind::Unary(..) => names.push("int"),
                ExprKind::Bool(_) => names.push("bool"),
                ExprKind::None => or_none = true,
                _ => return self.fail(e.span, "`Literal` lists constant values", "`Literal` berisi nilai konstan"),
            }
            if !self.more(b.0) {
                break;
            }
        }
        self.close(b, "", "")?;
        let span = self.span_from(start);
        let Some(first) = names.first().copied() else {
            return self.fail(span, "`Literal` lists constant values", "`Literal` berisi nilai konstan");
        };
        let word = if names.iter().all(|n| *n == first) { first } else { "Any" };
        let t = TypeExpr { kind: TypeExprKind::Name { path: vec![Ident { name: word.into(), span }], args: vec![] }, span };
        Ok(if or_none { TypeExpr { kind: TypeExprKind::Optional(Box::new(t)), span } } else { t })
    }

    /// Python's `Callable[[A, B], R]` is `fn(A, B) -> R`. `Callable[..., R]` says nothing about the
    /// parameters: only decorators can have it.
    fn callable(&mut self, path: Vec<Ident>, start: usize) -> P<TypeExpr> {
        self.mark(self.pos, mark::POSTFIX);
        let b = self.open()?;
        let params = if self.at(Op::LBracket) {
            Some(self.ty_list("`,` or ", "`,` atau ")?)
        } else if self.eat(Op::Ellipsis) {
            None
        } else if self.tok().word().is_some() && !self.at_kw(Kw::None) {
            // `Callable[P, R]` with `P = ParamSpec("P")`, and `Callable[Concatenate[int, P], R]`
            self.ty()?;
            None
        } else {
            return self.expected("the parameter types in brackets: `Callable[[int], str]`", "tipe parameter dalam kurung siku: `Callable[[int], str]`");
        };
        if !self.more(b.0) {
            return self.expected("`,` and the result type", "`,` dan tipe hasil");
        }
        let ret = self.ty()?;
        self.more(b.0);
        self.close(b, "", "")?;
        let kind = match params {
            Some(params) => TypeExprKind::Func { params, ret: Some(Box::new(ret)) },
            None => TypeExprKind::Name { path, args: vec![] },
        };
        Ok(TypeExpr { kind, span: self.span_from(start) })
    }

    /// `"Node"`: Python quotes names that are defined later. The quotes change nothing here.
    fn quoted_ty(&mut self) -> P<TypeExpr> {
        let span = self.span();
        let text = self.word_text(self.pos);
        let quotes = if text.len() >= 6 && (text.starts_with("\"\"\"") || text.starts_with("'''")) { 3 } else { 1 };
        let (lo, hi) = (span.lo as usize + quotes, (span.hi as usize).saturating_sub(quotes));
        if !text.starts_with(['"', '\'']) || lo >= hi || text.contains('\\') {
            return self.fail(span, "expected a type inside the quotes", "seharusnya ada tipe di dalam tanda kutip");
        }
        let lexed = lexer::lex_range(self.src, self.file, self.words, lo, hi);
        self.diags.extend(lexed.diags);
        self.bump();
        self.enter()?;
        let r = self.with_tokens(lexed.tokens, |p| {
            let t = p.ty()?;
            if p.tok().is_eof() { Ok(t) } else { p.expected("the end of the type", "akhir tipe") }
        });
        self.leave();
        r
    }

    /// Types separated by commas in any kind of bracket.
    fn ty_list(&mut self, en: &str, id: &str) -> P<Vec<TypeExpr>> {
        let b = self.open()?;
        let mut out = vec![];
        while self.pair(b.0) != Some(self.pos) {
            out.push(self.ty()?);
            if self.at(Op::Colon) && self.toks[b.0].is(Op::LParen) {
                self.error(self.span(), "parameters of a function type have no names", "parameter pada tipe fungsi tidak bernama");
                self.help("write only the types: `fn(int, str) -> bool`", "tulis tipenya saja: `fn(int, str) -> bool`");
                return Err(Reported);
            }
            if !self.more(b.0) {
                break;
            }
        }
        self.close(b, en, id)?;
        Ok(out)
    }

    /// `[T, U]` after the name of something generic.
    pub(super) fn generics(&mut self) -> P<Vec<Ident>> {
        if self.here(Op::Lt) {
            self.error(self.span(), "type parameters are written in `[ ]`", "parameter tipe ditulis di dalam `[ ]`");
            self.help("write `[T]`", "tulis `[T]`");
            return Err(Reported);
        }
        if !self.here(Op::LBracket) {
            return Ok(vec![]);
        }
        self.mark(self.pos, mark::POSTFIX);
        let b = self.open()?;
        let mut out: Vec<Ident> = vec![];
        while self.pair(b.0) != Some(self.pos) {
            let name = self.decl_name("a type parameter", "parameter tipe")?;
            if out.iter().any(|g| g.name == name.name) {
                self.error(
                    name.span,
                    format!("the type parameter `{}` appears twice", name.name),
                    format!("parameter tipe `{}` muncul dua kali", name.name),
                );
            }
            out.push(name);
            if self.at(Op::Colon) {
                self.error(self.span(), "type parameters have no bounds", "parameter tipe tidak punya batasan");
                self.help("the body is checked for every type it is used with", "isi diperiksa untuk setiap tipe yang dipakai");
                return Err(Reported);
            }
            if !self.more(b.0) {
                break;
            }
        }
        if out.is_empty() {
            self.error(self.span_of(b.0), "expected a type parameter", "seharusnya ada parameter tipe");
        }
        self.close(b, "`,` or ", "`,` atau ")?;
        Ok(out)
    }
}
