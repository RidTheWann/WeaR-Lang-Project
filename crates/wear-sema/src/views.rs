//! Classes that stand beside other base classes, see `linear`. An object of `class D(A, B)` has the memory
//! of a `B` with the fields of `A` behind it, so a value of type `A` can be an `A` or a `D`. The IR type of
//! such a value is the class that all of them inherit from, if need be an empty class above everything. Type
//! tests, fields and handlers of `A` look at the class of the object. Other classes know nothing of this.

use crate::decls::Decls;
use crate::lower::*;
use crate::tir::{TBlock, TCatch, TExpr, VarId, TK};
use crate::ty::*;
use wear_syntax::map::{HashMap, HashSet};
use wear_ir::*;
use wear_syntax::diag::Diag;
use wear_syntax::source::Span;

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub enum Access {
    Test,
    /// A generic class whatever its types are, for values of this IR type.
    Kind(TypeId),
    Get(u32),
    Set(u32),
}

#[derive(Default)]
pub struct Views {
    /// Classes with links, and the class that all their objects have above them.
    of: HashMap<DeclId, Option<DeclId>>,
    /// Classes that then get the empty class as their base class.
    tops: HashSet<DeclId>,
    root: Option<ClassId>,
    /// Functions that look at the class of the object. Written last, when all classes are known.
    pub made: Vec<(Ty, Access, FuncId)>,
    ids: HashMap<(Ty, Access), FuncId>,
    /// Generic classes that a test without their types has found, see `use_kind`.
    used: HashSet<Ty>,
}

impl Views {
    pub fn new(d: &Decls) -> Views {
        let mut below: HashMap<DeclId, Vec<DeclId>> = HashMap::default();
        for l in d.types.iter().filter_map(|t| t.link) {
            below.entry(l.of).or_default().push(l.class);
        }
        let line = |c: DeclId| {
            let up = std::iter::successors(Some(c), |c| d.ty(*c).base_decl);
            up.filter(|c| d.ty(*c).link.is_none()).collect::<Vec<_>>()
        };
        let mut v = Views::default();
        for (a, below) in below {
            let own = line(a);
            let lines: Vec<_> = below.into_iter().map(line).collect();
            let common = own.iter().copied().find(|c| lines.iter().all(|l| l.contains(c)));
            if common.is_none() {
                v.tops.extend(lines.iter().chain([&own]).filter_map(|l| l.last()));
            }
            v.of.insert(a, common);
        }
        v
    }

    pub fn is_empty(&self) -> bool {
        self.of.is_empty()
    }
}

impl<'a> Lower<'_, 'a> {
    /// Objects of other classes can have the class type `t`, too.
    pub fn is_viewed(&self, t: Ty) -> bool {
        !self.views.is_empty() && matches!(self.c.t.kind_ref(t), TyK::Nom(d, _) if self.views.of.contains_key(d))
    }

    /// The class of the IR that a value with the class type `t` has.
    pub fn view(&mut self, t: Ty) -> ClassId {
        let TyK::Nom(d, _) = self.c.t.get(t) else { return self.class(t) };
        let Some(common) = self.views.of.get(&d).copied() else { return self.class(t) };
        let Some(common) = common else { return self.root_class() };
        let base = self.c.in_line(t, common).unwrap_or(t);
        let base = self.c.t.zonk(base);
        self.class(base)
    }

    fn root_class(&mut self) -> ClassId {
        if let Some(c) = self.views.root {
            return c;
        }
        let id = ClassId(self.classes.len() as u32);
        self.classes.push(Class { name: "object".into(), symbol: String::new(), base: None, fields: vec![], vtable: vec![], del: None });
        self.class_ty.push(ERROR);
        self.views.root = Some(id);
        id
    }

    /// The base class in the IR.
    pub fn base_class(&mut self, t: Ty) -> Option<ClassId> {
        let mut at = t;
        while let Some(b) = self.c.base_type(at) {
            at = self.c.t.zonk(b);
            if !matches!(self.c.t.kind_ref(at), TyK::Nom(d, _) if self.c.d.ty(*d).link.is_some()) {
                return Some(self.class(at));
            }
        }
        let top = matches!(self.c.t.kind_ref(t), TyK::Nom(d, _) if self.views.tops.contains(d));
        top.then(|| self.root_class())
    }

    fn below(&self, a: TypeId, b: TypeId) -> bool {
        match (self.types.get(a), self.types.get(b)) {
            (Type::Class(a), Type::Class(b)) => std::iter::successors(Some(*a), |c| self.classes[c.0 as usize].base).any(|c| c == *b),
            _ => true,
        }
    }

    /// A value of type `a` is one of type `b`, or an object of a class below it.
    pub fn fits(&self, a: TypeId, b: TypeId) -> bool {
        let pair = match (self.types.get(a), self.types.get(b)) {
            _ if a == b => return true,
            (Type::Optional(x), Type::Optional(y)) => (*x, *y),
            (Type::Func { params: ps, ret: x }, Type::Func { params: qs, ret: y }) if ps == qs => (*x, *y),
            _ => (a, b),
        };
        self.is_class(pair.0) && self.is_class(pair.1) && self.below(pair.0, pair.1)
    }

    /// The same object with another class type.
    pub fn convert(&self, e: Expr, to: TypeId) -> Expr {
        if e.ty == to {
            return e;
        }
        let (up, span) = (self.below(e.ty, to), e.span);
        let e = Box::new(e);
        ex(if up { ExprKind::Upcast(e) } else { ExprKind::Downcast(e) }, to, span)
    }

    /// The object `o` as one of exactly the memory of its class type, if that is known: `self` in a method,
    /// which is another function for every class that has the method as a second base class.
    fn exact(&mut self, o: &TExpr, e: Expr) -> Option<Expr> {
        let v = |v: &VarId| self.src.own == Some(*v);
        if !matches!(&o.kind, TK::Var(x) if v(x)) {
            return None;
        }
        let t = self.c.t.zonk(o.ty);
        let class = self.class(t);
        let to = self.types.intern(Type::Class(class));
        Some(self.convert(e, to))
    }

    /// The field `i` of `o`, or its object if that has to be asked for the field.
    pub fn field(&mut self, o: &TExpr, i: u32, e: Expr, ty: TypeId, span: Span) -> Result<Expr, Expr> {
        let t = self.c.t.zonk(o.ty);
        let field = |e: Expr| Ok(ex(ExprKind::Field(Box::new(e), i), ty, span));
        if !self.is_viewed(t) {
            return field(e);
        }
        let class = self.view(t);
        if (i as usize) < self.classes[class.0 as usize].fields.len() {
            return field(e);
        }
        match self.exact(o, e.clone()) {
            Some(e) => field(e),
            None => Err(e),
        }
    }

    /// Calls the function that does this for objects of the class type `t`.
    pub fn ask(&mut self, t: Ty, what: Access, object: Expr, value: Option<Expr>, span: Span) -> Expr {
        let t = self.c.t.zonk(t);
        let class = self.view(t);
        let class = self.types.intern(Type::Class(class));
        let field = |s: &mut Self, i: u32| {
            let (name, ty) = s.c.fields(t)[i as usize].clone();
            (format!(".{name}"), s.ty(ty))
        };
        let (name, ret, more) = match what {
            Access::Test | Access::Kind(_) => ("is ".to_string(), TypeTable::BOOL, None),
            Access::Get(i) => {
                let (name, ty) = field(self, i);
                (format!("get{name} "), ty, None)
            }
            Access::Set(i) => {
                let (name, ty) = field(self, i);
                (format!("set{name} "), TypeTable::UNIT, Some(ty))
            }
        };
        let f = match self.views.ids.get(&(t, what)) {
            Some(f) => *f,
            None => {
                let mut params = vec![("a".to_string(), class)];
                params.extend(more.map(|t| ("b".to_string(), t)));
                let name = format!("{name}{}", self.c.show(t));
                let f = self.reserve(name, params, ret, span);
                self.views.ids.insert((t, what), f);
                self.views.made.push((t, what, f));
                f
            }
        };
        let mut args = vec![self.convert(object, class)];
        args.extend(value);
        ex(ExprKind::Call(f, args), ret, span)
    }

    fn is_meant(&mut self, sub: Ty, t: Ty, what: Access) -> bool {
        let Access::Kind(_) = what else { return self.c.is_subtype(sub, t) };
        let TyK::Nom(d, _) = self.c.t.get(t) else { return false };
        self.c.in_line(sub, d).is_some()
    }

    /// The object is used as a `Box` although only `isinstance(x, Box)` says so.
    pub fn use_kind(&mut self, t: Ty) {
        if self.c.loose_tests.contains(&t) {
            let t = self.c.t.zonk(t);
            self.views.used.insert(t);
        }
    }

    /// `isinstance(x, Box)` where `class Box(Generic[T])`: a `Box` of anything.
    fn any_kind(&mut self, a: Expr, t: Ty, span: Span) -> Expr {
        let what = Access::Kind(a.ty);
        let f = match self.views.ids.get(&(t, what)) {
            Some(f) => *f,
            None => {
                let f = self.reserve(format!("is {}", self.c.show(t)), vec![("a".to_string(), a.ty)], TypeTable::BOOL, span);
                self.views.ids.insert((t, what), f);
                self.views.made.push((t, what, f));
                f
            }
        };
        ex(ExprKind::Call(f, vec![a]), TypeTable::BOOL, span)
    }

    /// The body of such a function: a test for every class that is enough to tell the objects apart.
    pub fn answer(&mut self, t: Ty, what: Access, f: FuncId) -> Block {
        let span = self.funcs[f.0 as usize].span;
        let local = |s: &Self, i: u32| ex(ExprKind::Local(LocalId(i)), s.funcs[f.0 as usize].locals[i as usize].ty, span);
        let mut classes: Vec<ClassId> = vec![];
        for c in self.made.clone() {
            let ty = self.class_ty[c.0 as usize];
            if !self.is_meant(ty, t, what) {
                continue;
            }
            // The topmost class of this line whose objects are all of type `t`.
            let mut top = c;
            while let Some(b) = self.classes[top.0 as usize].base {
                let ty = self.class_ty[b.0 as usize];
                if ty == ERROR || !self.is_meant(ty, t, what) {
                    break;
                }
                top = b;
            }
            if !classes.contains(&top) {
                classes.push(top);
            }
        }
        classes.sort();
        if matches!(what, Access::Kind(_)) && self.views.used.contains(&t) {
            if let Some(other) = classes.iter().map(|c| self.class_ty[c.0 as usize]).find(|c| !self.c.is_subtype(*c, t)) {
                let (name, one) = (self.c.show(other), self.c.show(t));
                self.diags.push(
                    Diag::error(
                        span,
                        format!("which `{}` this object is stays open: the program has `{name}`, too", name.split('[').next().unwrap_or(&name)),
                        format!("tidak jelas `{}` yang mana objek ini: program juga punya `{name}`", name.split('[').next().unwrap_or(&name)),
                    )
                    .help(format!("ask for one of them, `isinstance(x, {one})`"), format!("tanyakan salah satunya, `isinstance(x, {one})`")),
                );
            }
        }
        let a = local(self, 0);
        let test = |c: ClassId| ex(ExprKind::IsInstance(Box::new(a.clone()), c), TypeTable::BOOL, span);
        let end = |e: Option<Expr>| st(StmtKind::Return(e), span);
        let index = match what {
            Access::Test | Access::Kind(_) => {
                let any = classes.into_iter().map(test).reduce(|a, b| ex(ExprKind::Or(Box::new(a), Box::new(b)), TypeTable::BOOL, span));
                return vec![end(Some(any.unwrap_or_else(|| ex(ExprKind::Bool(false), TypeTable::BOOL, span))))];
            }
            Access::Get(i) | Access::Set(i) => i,
        };
        let name = self.c.fields(t)[index as usize].0.to_string();
        let mut out = vec![];
        let n = classes.len();
        for (k, c) in classes.into_iter().enumerate() {
            let Some(i) = self.classes[c.0 as usize].fields.iter().position(|f| *f.name == *name) else { continue };
            let class = self.types.intern(Type::Class(c));
            let o = self.convert(a.clone(), class);
            let ty = self.classes[c.0 as usize].fields[i].ty;
            let field = ex(ExprKind::Field(Box::new(o), i as u32), ty, span);
            let body = match what {
                Access::Set(_) => vec![st(StmtKind::Assign(field, local(self, 1)), span), end(None)],
                _ => vec![end(Some(field))],
            };
            if k + 1 == n {
                out.extend(body);
            } else {
                out.push(st(StmtKind::If(test(c), body, vec![]), span));
            }
        }
        if out.is_empty() {
            // No object of this type is ever made.
            let never = bi(Builtin::Panic, vec![text("no such object", span)], TypeTable::UNIT, span);
            out.push(st(StmtKind::Expr(never), span));
        }
        out
    }

    /// Handlers from the first one on that has to ask for the class of the error: one handler for all errors
    /// that raises again what none of them takes.
    pub fn handlers(&mut self, catches: &[TCatch], span: Span) -> Catch {
        let error = self.c.error_type();
        let ty = self.ty(error);
        let Type::Class(class) = *self.types.get(ty) else { unreachable!("the class of errors is a class") };
        let var = self.new_local("error", ty);
        let object = ex(ExprKind::Local(var), ty, span);
        let mut body = vec![st(StmtKind::Raise(object.clone()), span)];
        for c in catches.iter().rev() {
            let test = self.class_test(object.clone(), c.class, span);
            let to = self.ty(c.class);
            let mut ss = vec![];
            if let Some(v) = c.var {
                let value = self.convert(object.clone(), to);
                self.let_value(v, value, span, &mut ss);
            }
            let block: &TBlock = &c.body;
            self.stmts(block, &mut ss);
            body = vec![st(StmtKind::If(test, ss, body), span)];
        }
        Catch { class, var: Some(var), body }
    }

    /// The types of dict keys that are this type in the IR.
    pub fn key_types(&mut self, key: TypeId) -> Vec<Ty> {
        if self.views.is_empty() {
            return vec![];
        }
        let mut all: Vec<Ty> = self.ids.iter().filter(|x| *x.1 == key).map(|x| *x.0).collect();
        all.sort();
        all.dedup();
        let every = all.clone();
        all.retain(|t| !every.iter().any(|u| u != t && self.c.is_subtype(*t, *u)));
        all
    }

    /// Hash and equality of keys whose type depends on the object.
    pub fn mixed_key(&mut self, key: TypeId, types: Vec<Ty>) -> KeyOps {
        let span = Span::default();
        if !self.is_class(key) {
            let (a, b) = (self.c.show(types[0]), self.c.show(types[1]));
            self.diags.push(Diag::error(
                span,
                format!("a program cannot have both `{a}` and `{b}` as the type of dict keys or set elements"),
                format!("program tidak bisa memakai `{a}` dan `{b}` sekaligus sebagai tipe kunci dict atau elemen set"),
            ));
        }
        let mut make = |two: bool| {
            let mut params = vec![("a".to_string(), key)];
            params.extend(two.then(|| ("b".to_string(), key)));
            let ret = if two { TypeTable::BOOL } else { TypeTable::INT };
            let f = self.reserve(if two { "key_eq object" } else { "key_hash object" }.into(), params, ret, span);
            let x = |i| ex(ExprKind::Local(LocalId(i)), key, span);
            let mut body = vec![];
            for t in &types {
                let g = self.synth(if two { Syn::KeyEq } else { Syn::KeyHash }, *t);
                let args = if two { vec![x(0), x(1)] } else { vec![x(0)] };
                let mut test = self.class_test(x(0), *t, span);
                if two {
                    let other = self.class_test(x(1), *t, span);
                    test = ex(ExprKind::And(Box::new(test), Box::new(other)), TypeTable::BOOL, span);
                }
                let call = ex(ExprKind::Call(g, args), ret, span);
                body.push(st(StmtKind::If(test, vec![st(StmtKind::Return(Some(call)), span)], vec![]), span));
            }
            let never = if two { ExprKind::Bool(false) } else { ExprKind::Int(0) };
            body.push(st(StmtKind::Return(Some(ex(never, ret, span))), span));
            self.funcs[f.0 as usize].body = body;
            f
        };
        KeyOps { hash: make(false), eq: make(true) }
    }

    pub fn class_test(&mut self, a: Expr, t: Ty, span: Span) -> Expr {
        if self.c.loose_tests.contains(&t) {
            let t = self.c.t.zonk(t);
            return self.any_kind(a, t, span);
        }
        let t = self.c.t.zonk(t);
        if self.is_viewed(t) {
            return self.ask(t, Access::Test, a, None, span);
        }
        let c = self.class(t);
        ex(ExprKind::IsInstance(Box::new(a), c), TypeTable::BOOL, span)
    }
}
