//! Type annotations as Python programs write them.
//!
//! Every function is compiled for the types it is called with, and types of variables and results
//! are found out. So an annotation that WeaR has no type for (`Any`, `int | str`, `Iterable[T]`, a
//! `TypeVar` of the function) is only a comment, and is removed here. A union of classes stays, for
//! `unite` gives them a common base class. The others are written in
//! WeaR's way: `Union[int, float]` is `float`, `Row = dict[str, int]` is a `type`.

use crate::decorate::{blocks_mut, rewrite, OPEN};
use crate::modules::{ModId, Parsed};
use crate::scan::{self, Name};
use wear_syntax::map::{HashMap, HashSet};
use std::rc::Rc;
use wear_syntax::ast::*;
use wear_syntax::marks::Mark;
use wear_syntax::source::Span;

/// Modules that export these names.
const MODULES: [&str; 3] = ["typing", "collections/abc", "typing_extensions"];

/// Names that mean the same without an import.
/// Values of several plain types, `int | str`. The checker makes it a `Json`.
pub const MIXED: &str = "__Mixed";
const PLAIN: [&str; 4] = ["Any", "Callable", "Union", "object"];

/// As the type of a parameter they accept everything that has some methods.
const ABILITIES: &[&str] = &[
    "Iterable",
    "Sequence",
    "MutableSequence",
    "Collection",
    "Container",
    "Reversible",
    "Mapping",
    "MutableMapping",
    "AbstractSet",
    "MutableSet",
    "Sized",
    "Hashable",
    "SupportsInt",
    "SupportsFloat",
    "SupportsIndex",
    "SupportsAbs",
    "SupportsRound",
];

/// What `async` functions give. The last argument is the type of the results or, for the second group, the first one.
const RESULTS: [&str; 2] = ["Awaitable", "Coroutine"];
const STREAMS: [&str; 3] = ["AsyncIterator", "AsyncIterable", "AsyncGenerator"];

const CONTAINERS: [&str; 9] = ["list", "dict", "set", "daftar", "kamus", "himpunan", "List", "Dict", "Set"];

/// `Generator[int, str, None]`: the type of a generator that gets or returns values. Only the function knows it exactly,
/// so the annotation of a variable or a list says nothing.
fn gets_values(path: &[Ident], args: &[TypeExpr]) -> bool {
    path.last().is_some_and(|n| &*n.name == "Generator") && args.len() == 3 && !args[1..].iter().all(|a| is(a, "none") || crate::decorate::is_any(a))
}

/// Returns whether an annotation says that values of several plain types are meant: `int | str`, `dict[str, Any]`.
/// `classes` gets `T` for the parameter `kind: type[T]`.
/// Whether the module imports something that is handled here.
pub fn is_imported(body: &Block) -> bool {
    let mut t = Typing::default();
    body.iter().for_each(|s| if let StmtKind::Import(i) = &s.kind { t.import(i) });
    !t.names.is_empty()
}

pub fn run(body: &mut Block, mods: &[Parsed], imports: &HashMap<Span, ModId>, is_std: bool, classes: &mut HashMap<Span, Name>) -> bool {
    let mut t = Typing { is_std, ..Typing::default() };
    if !is_std {
        let own: HashSet<Name> = body.iter().filter_map(defined).collect();
        t.names.extend(PLAIN.into_iter().filter(|n| !own.contains(*n)).map(|n| (n.into(), n)));
    }
    for s in body.iter() {
        if let StmtKind::Import(i) = &s.kind {
            t.import(i);
        }
    }
    t.find_joinable(body);
    t.definitions(body);
    t.protocols(body, mods, imports);
    t.block(body, &[], true);
    if !t.wrappers.is_empty() {
        rewrite(body, &mut |e| t.call(e));
    }
    classes.extend(t.classes);
    t.mixes.get()
}

/// `if TYPE_CHECKING:` contains imports for annotations. They are ordinary imports here.
pub fn open_checks(body: &mut Block) {
    let is_check = |c: &Expr| dotted(c).is_some_and(|n| matches!(&*n, "TYPE_CHECKING" | "typing.TYPE_CHECKING"));
    if !body.iter().any(|s| matches!(&s.kind, StmtKind::If { branches, .. } if is_check(&branches[0].0))) {
        return;
    }
    for s in std::mem::take(body) {
        match s.kind {
            StmtKind::If { mut branches, .. } if is_check(&branches[0].0) => body.extend(branches.remove(0).1),
            kind => body.push(Stmt { kind, span: s.span }),
        }
    }
}

#[derive(Default)]
struct Typing {
    is_std: bool,
    /// How the program writes a name of `typing`, and that name.
    names: HashMap<Name, &'static str>,
    /// `T = TypeVar("T")`
    vars: HashSet<Name>,
    /// Aliases of types that say nothing.
    open: HashSet<Name>,
    /// Protocols that a parameter accepts by their methods.
    loose: HashSet<Name>,
    /// Classes that can get a common base class, see `unite`, and aliases of their unions.
    joinable: HashSet<Name>,
    /// `Number = Union[int, float]`
    numbers: HashSet<Name>,
    /// `Scalar = Union[int, str]`: different kinds of plain data.
    data: HashSet<Name>,
    mixes: std::cell::Cell<bool>,
    /// Parameters `kind: type[T]` with their `T`
    classes: HashMap<Span, Name>,
    /// `UserId = NewType("UserId", int)` and `cast`: calls that give their last argument back.
    wrappers: HashSet<String>,
}

/// Every name of `typing` that is handled here.
const KNOWN: &[&str] = &[
    "Any", "Callable", "Union", "Optional", "Type", "Self", "Text", "AnyStr", "TypeVar", "ParamSpec", "Concatenate", "NewType", "TypeAlias", "overload", "cast",
    "NoReturn", "Never", "LiteralString",
];

fn defined(s: &Stmt) -> Option<Name> {
    Some(match &s.kind {
        StmtKind::Class(c) => c.name.name.clone(),
        StmtKind::Enum(e) => e.name.name.clone(),
        StmtKind::TypeAlias { name, .. } => name.name.clone(),
        _ => return None,
    })
}

fn dotted(e: &Expr) -> Option<String> {
    match &e.kind {
        ExprKind::Name(n) => Some(n.to_string()),
        ExprKind::Attr { obj, name, optional: false } => Some(format!("{}.{}", dotted(obj)?, name.name)),
        _ => None,
    }
}

fn joined(path: &[Ident]) -> String {
    path.iter().map(|p| &*p.name).collect::<Vec<_>>().join(".")
}

fn named(name: &str, args: Vec<TypeExpr>, span: Span) -> TypeExpr {
    TypeExpr { kind: TypeExprKind::Name { path: vec![Ident { name: name.into(), span }], args }, span }
}

fn optional(t: TypeExpr) -> TypeExpr {
    let span = t.span;
    if matches!(t.kind, TypeExprKind::Optional(_)) { t } else { TypeExpr { kind: TypeExprKind::Optional(Box::new(t)), span } }
}

fn is(t: &TypeExpr, name: &str) -> bool {
    let same = |n: &str| n == name || matches!((n, name), ("bulat", "int") | ("desimal", "float"));
    matches!(&t.kind, TypeExprKind::Name { path, args } if args.is_empty() && path.len() == 1 && same(&path[0].name))
}

fn is_union(t: &TypeExpr) -> bool {
    matches!(&t.kind, TypeExprKind::Name { path, .. } if &*path[0].name == "Union")
}

/// The type that an expression describes, as in `Row = dict[str, int]`.
fn expr_type(e: &Expr) -> Option<TypeExpr> {
    let span = e.span;
    Some(match &e.kind {
        ExprKind::None => named("none", vec![], span),
        ExprKind::Name(n) => named(n, vec![], span),
        ExprKind::Str(s) if s.chars().all(|c| c.is_alphanumeric() || c == '_') => named(s, vec![], span),
        ExprKind::Attr { obj, name, .. } => {
            let mut t = expr_type(obj)?;
            let TypeExprKind::Name { path, .. } = &mut t.kind else { return None };
            path.push(name.clone());
            TypeExpr { span, ..t }
        }
        ExprKind::Binary(BinOp::BitOr, a, b) => named("Union", vec![expr_type(a)?, expr_type(b)?], span),
        ExprKind::Index { obj, index } => {
            let mut t = expr_type(obj)?;
            let items = match &index.kind {
                ExprKind::Tuple(xs) => xs.iter().collect(),
                _ => vec![&**index],
            };
            let TypeExprKind::Name { path, args } = &mut t.kind else { return None };
            let word = path.last()?.name.clone();
            if &*word == "Literal" {
                return Some(named(literal_type(items.first()?)?, vec![], span));
            }
            if let ("Callable", [params, ret]) = (&*word, &items[..]) {
                let ExprKind::List(ps) = &params.kind else { return Some(named("Callable", vec![], span)) };
                let params = ps.iter().map(expr_type).collect::<Option<_>>()?;
                return Some(TypeExpr { kind: TypeExprKind::Func { params, ret: Some(Box::new(expr_type(ret)?)) }, span });
            }
            if matches!(&*word, "tuple" | "Tuple") {
                return Some(TypeExpr { kind: TypeExprKind::Tuple(items.into_iter().map(expr_type).collect::<Option<_>>()?), span });
            }
            *args = items.into_iter().map(expr_type).collect::<Option<_>>()?;
            TypeExpr { span, ..t }
        }
        _ => return None,
    })
}

pub fn literal_type(e: &Expr) -> Option<&'static str> {
    Some(match &e.kind {
        ExprKind::Str(_) => "str",
        ExprKind::Int(_) | ExprKind::Unary(..) => "int",
        ExprKind::Bool(_) => "bool",
        _ => return None,
    })
}

/// Can `X = <this>` only mean a type?
fn describes_type(e: &Expr) -> bool {
    match &e.kind {
        ExprKind::Index { obj, .. } => dotted(obj).is_some_and(|n| {
            let word = n.rsplit('.').next().unwrap_or(&n);
            CONTAINERS.contains(&word) || matches!(word, "tuple" | "Tuple" | "Optional" | "Union" | "Callable" | "Literal") || ABILITIES.contains(&word) || RESULTS.contains(&word)
        }),
        ExprKind::Binary(BinOp::BitOr, a, b) => {
            let plain = |e: &Expr| matches!(&e.kind, ExprKind::None) || matches!(&e.kind, ExprKind::Name(n) if matches!(&**n, "int" | "float" | "str" | "bool" | "bulat" | "desimal" | "teks" | "logika"));
            (plain(a) || describes_type(a)) && (plain(b) || describes_type(b))
        }
        _ => false,
    }
}

impl Typing {
    fn import(&mut self, i: &Import) {
        let known = |path: &[Ident]| MODULES.contains(&&*path.iter().map(|p| &*p.name).collect::<Vec<_>>().join("/"));
        let all = || KNOWN.iter().chain(ABILITIES).chain(&RESULTS).chain(&STREAMS).copied();
        match i {
            Import::From { path, names } if known(path) => {
                for n in all() {
                    if names.is_empty() {
                        self.names.insert(n.into(), n);
                    }
                    for (_, alias) in names.iter().filter(|x| &*x.0.name == n) {
                        self.names.insert(alias.as_ref().map_or(n.into(), |a| a.name), n);
                    }
                }
                for (n, alias) in names.iter().filter(|n| &*n.0.name == "Set" && &*path[0].name == "collections") {
                    self.names.insert(alias.as_ref().unwrap_or(n).name, "AbstractSet");
                }
            }
            Import::Module { path, alias } if known(path) => {
                let at = alias.as_ref().map_or_else(|| joined(path), |a| a.name.to_string());
                all().chain(["Iterator", "Generator"]).for_each(|n| {
                    self.names.insert(format!("{at}.{n}").into(), n);
                });
            }
            _ => {}
        }
    }

    fn real(&self, e: &Expr) -> Option<&'static str> {
        match &e.kind {
            ExprKind::Name(n) => self.names.get(n).copied(),
            _ => self.names.get(&*dotted(e)?).copied(),
        }
    }

    /// The name of `typing` that the path stands for.
    fn said(&self, path: &[Ident]) -> Option<&'static str> {
        match path {
            [n] => self.names.get(&n.name).copied(),
            _ => self.names.get(&*joined(path)).copied(),
        }
    }

    /// Takes out what defines names for types.
    fn definitions(&mut self, body: &mut Block) {
        let mut out = vec![];
        for s in std::mem::take(body) {
            let (target, declared, value) = match &s.kind {
                StmtKind::Assign { targets, value } if targets.len() == 1 => (&targets[0], None, value),
                StmtKind::Decl { target, ty, value: Some(value), .. } => (target, ty.as_ref(), value),
                _ => {
                    out.push(s);
                    continue;
                }
            };
            let ExprKind::Name(n) = &target.kind else {
                out.push(s);
                continue;
            };
            let name = Ident { name: n.clone(), span: target.span };
            let is_alias = matches!(declared, Some(TypeExpr { kind: TypeExprKind::Name { path, .. }, .. })
                if self.said(path) == Some("TypeAlias"));
            let mut ty = None;
            match &value.kind {
                ExprKind::Call { callee, args } => match self.real(callee) {
                    Some("TypeVar" | "ParamSpec") => {
                        self.vars.insert(name.name);
                        continue;
                    }
                    Some("NewType") if args.len() == 2 => {
                        ty = expr_type(&args[1].value);
                        if ty.is_some() {
                            self.wrappers.insert(name.name.to_string());
                        }
                    }
                    _ => {}
                },
                _ if is_alias || (declared.is_none() && describes_type(value)) => ty = expr_type(value),
                _ => {}
            }
            match ty {
                Some(ty) => out.push(Stmt { kind: StmtKind::TypeAlias { name, generics: vec![], ty }, span: s.span }),
                None => out.push(s),
            }
        }
        for s in out {
            if let StmtKind::TypeAlias { name, generics, ty } = s.kind {
                if self.is_number(&ty) {
                    self.numbers.insert(name.name.clone());
                } else if self.is_mixed(&ty) {
                    self.data.insert(name.name.clone());
                }
                match self.normal(ty, false) {
                    Some(ty) if is_union(&ty) => {
                        self.joinable.insert(name.name.clone());
                        body.push(Stmt { kind: StmtKind::TypeAlias { name, generics, ty }, span: s.span });
                    }
                    Some(ty) => body.push(Stmt { kind: StmtKind::TypeAlias { name, generics, ty }, span: s.span }),
                    None => {
                        self.open.insert(name.name);
                    }
                }
            } else {
                body.push(s);
            }
        }
        self.wrappers.extend(self.names.iter().filter(|n| *n.1 == "cast").map(|n| n.0.to_string()));
    }

    fn call(&self, e: &mut Expr) {
        if let ExprKind::Call { callee, args } = &mut e.kind {
            if args.iter().all(|a| a.name.is_none()) && dotted(callee).is_some_and(|n| self.wrappers.contains(&n)) {
                if let Some(a) = args.pop() {
                    *e = a.value;
                }
            }
        }
    }

    /// Surely `normal` gives the type back as it is, wherever it stands: `str`, `dict[str, list[int]]`.
    fn is_plain(&self, t: &TypeExpr) -> bool {
        match &t.kind {
            TypeExprKind::Name { path, args } => {
                let [Ident { name: n, .. }] = &path[..] else { return false };
                let special = match &**n {
                    "Generator" | "Final" => true,
                    "tuple" | "Tuple" => args.is_empty(),
                    "type" => !args.is_empty(),
                    _ => false,
                };
                !special
                    && !self.names.contains_key(n)
                    && ![&self.vars, &self.open, &self.loose, &self.numbers].iter().any(|names| names.contains(n))
                    && args.iter().all(|a| self.is_plain(a))
            }
            TypeExprKind::Tuple(ts) => ts.iter().all(|t| self.is_plain(t)),
            _ => false,
        }
    }

    /// None: the type says nothing. `param`: it stands behind a parameter.
    fn normal(&self, t: TypeExpr, param: bool) -> Option<TypeExpr> {
        let span = t.span;
        let all = |ts: Vec<TypeExpr>| ts.into_iter().map(|t| self.normal(t, param)).collect::<Option<Vec<_>>>();
        let one = |t: Box<TypeExpr>| self.normal(*t, param);
        let kind = match t.kind {
            TypeExprKind::Optional(t) => return Some(optional(one(t)?)),
            TypeExprKind::Weak(t) => TypeExprKind::Weak(Box::new(one(t)?)),
            TypeExprKind::Tuple(ts) => TypeExprKind::Tuple(all(ts)?),
            TypeExprKind::Func { params, ret } => TypeExprKind::Func {
                params: all(params)?,
                ret: match ret {
                    Some(r) => Some(Box::new(one(r)?)),
                    None => None,
                },
            },
            TypeExprKind::Name { path, args } => {
                let word = &path[0].name;
                if path.len() == 1 && (self.vars.contains(word) || self.open.contains(word) || (param && self.loose.contains(word))) {
                    return None;
                }
                // `*args: P.args, **kwargs: P.kwargs`
                if path.len() == 2 && self.vars.contains(word) && matches!(&*path[1].name, "args" | "kwargs") {
                    return None;
                }
                let count = args.len();
                let said = self.said(&path);
                if !self.is_std && CONTAINERS.contains(&&*path[path.len() - 1].name) && args.last().is_some_and(|a| self.is_any(a)) {
                    self.mixes.set(true);
                }
                match said {
                    Some("Any" | "Callable" | "Self" | "object" | "NoReturn" | "Never") => return None,
                    Some("Type") => return self.class(args, param, span),
                    Some("Text" | "AnyStr" | "LiteralString") => return Some(named("str", vec![], span)),
                    Some("Optional") if count == 1 => return Some(optional(all(args)?.remove(0))),
                    Some("Union") if count > 0 => {
                        if self.joins(&args) {
                            return Some(named("Union", args, span));
                        }
                        return self.union(args, param);
                    }
                    Some(a) if ABILITIES.contains(&a) => {
                        let of = match a {
                            _ if param => return None,
                            "Sequence" | "MutableSequence" | "Collection" => "list",
                            "Mapping" | "MutableMapping" => "dict",
                            "AbstractSet" | "MutableSet" => "set",
                            _ => return None,
                        };
                        return Some(named(of, all(args).unwrap_or_default(), span));
                    }
                    // Tasks and other objects with `__await__` or `__aiter__` are accepted as well.
                    Some(a) if RESULTS.contains(&a) || STREAMS.contains(&a) => {
                        if param {
                            return None;
                        }
                        let (of, part) = if RESULTS.contains(&a) { ("coroutine", args.into_iter().last()) } else { ("async_iter", args.into_iter().next()) };
                        return Some(named(of, vec![self.normal(part?, false)?], span));
                    }
                    _ if !self.is_std && gets_values(&path, &args) => return None,
                    Some("Iterator" | "Generator") if path.len() > 2 => {
                        let mut args = all(args)?;
                        args.truncate(1);
                        return Some(named("iter", args, span));
                    }
                    _ => {}
                }
                // The parts are found out.
                if !self.is_std && path.len() == 1 && matches!(&**word, "tuple" | "Tuple") && count == 0 {
                    return None;
                }
                if path.len() == 1 && &**word == "type" && count > 0 {
                    return self.class(args, param, span);
                }
                let last = &*path[path.len() - 1].name;
                let known = CONTAINERS.contains(&last);
                // `list[int | float]` and `dict[str, int | float]` keep the ints.
                let both = known && !self.is_std && !last.eq_ignore_ascii_case("tuple") && args.iter().any(|a| self.is_number(a));
                if both && param {
                    return Some(TypeExpr { kind: TypeExprKind::Name { path, args: vec![] }, span });
                }
                let args = if both {
                    args.into_iter().map(|a| if self.is_number(&a) { Some(self.mixed(a.span)) } else { self.normal(a, param) }).collect()
                } else {
                    all(args)
                };
                match args {
                    Some(args) => TypeExprKind::Name { path, args },
                    // `list[Any]`: the contents are found out.
                    None if known => TypeExprKind::Name { path, args: vec![] },
                    None => return None,
                }
            }
        };
        Some(TypeExpr { kind, span })
    }

    /// The type of values of several types
    fn mixed(&self, span: Span) -> TypeExpr {
        self.mixes.set(true);
        named(MIXED, vec![], span)
    }

    /// The name `T` in `type[T]`
    fn class_of(&self, t: &TypeExpr) -> Option<Name> {
        let TypeExprKind::Name { path, args } = &t.kind else { return None };
        let TypeExprKind::Name { path: of, args: none } = &args.first()?.kind else { return None };
        let class = self.said(path) == Some("Type") || path.len() == 1 && &*path[0].name == "type";
        (class && of.len() == 1 && none.is_empty()).then(|| of[0].name.clone())
    }

    /// `type[Shape]`
    fn class(&self, mut args: Vec<TypeExpr>, param: bool, span: Span) -> Option<TypeExpr> {
        if param || args.len() != 1 {
            return None;
        }
        Some(named("__Class", vec![self.normal(args.remove(0), param)?], span))
    }

    /// `int | float`, perhaps with `None`
    fn is_number(&self, t: &TypeExpr) -> bool {
        match &t.kind {
            TypeExprKind::Optional(t) => self.is_number(t),
            TypeExprKind::Name { path, .. } if path.len() == 1 && self.numbers.contains(&path[0].name) => true,
            TypeExprKind::Name { path, args } if args.len() == 1 && self.said(path) == Some("Optional") => self.is_number(&args[0]),
            TypeExprKind::Name { path, args } if self.said(path) == Some("Union") => {
                let has = |n: &str| args.iter().any(|a| is(a, n));
                has("int") && has("float") && args.iter().all(|a| is(a, "int") || is(a, "float") || is(a, "none"))
            }
            _ => false,
        }
    }

    /// `Num | Add`: both can get the same base class.
    fn joins(&self, parts: &[TypeExpr]) -> bool {
        let ok = |t: &TypeExpr| matches!(&t.kind, TypeExprKind::Name { path, args } if path.len() == 1 && args.is_empty() && self.joinable.contains(&path[0].name));
        parts.iter().filter(|t| !is(t, "none")).count() > 1 && parts.iter().all(|t| is(t, "none") || ok(t))
    }

    fn find_joinable(&mut self, body: &Block) {
        let classes: HashMap<&Name, &ClassDef> =
            body.iter().filter_map(|s| if let StmtKind::Class(c) = &s.kind { Some((&c.name.name, &**c)) } else { None }).collect();
        let free = |c: &ClassDef| {
            let mut c = c;
            for _ in 0..50 {
                match &c.base {
                    None => return c.generics.is_empty() && !c.is_struct && !c.protocol,
                    Some(TypeExpr { kind: TypeExprKind::Name { path, args }, .. }) if path.len() == 1 && args.is_empty() => match classes.get(&path[0].name) {
                        Some(b) => c = b,
                        None => return false,
                    },
                    Some(_) => return false,
                }
            }
            false
        };
        self.joinable = classes.values().filter(|c| c.generics.is_empty() && free(c)).map(|c| c.name.name.clone()).collect();
    }

    fn union(&self, parts: Vec<TypeExpr>, param: bool) -> Option<TypeExpr> {
        let mut found: Vec<TypeExpr> = vec![];
        let mut or_none = false;
        for p in parts {
            let p = self.normal(p, param)?;
            let p = match p.kind {
                TypeExprKind::Optional(t) => {
                    or_none = true;
                    *t
                }
                _ => p,
            };
            if is(&p, "none") {
                or_none = true;
            } else if !found.iter().any(|f| is(&p, "int") && is(f, "int") || is(&p, "float") && is(f, "float")) {
                found.push(p);
            }
        }
        if found.len() == 2 && found.iter().any(|f| is(f, "int")) {
            found.retain(|f| !is(f, "int"));
            if !is(&found[0], "float") {
                return None;
            }
        }
        if found.len() > 1 && found.iter().all(|t| self.is_data(t)) {
            self.mixes.set(true);
        }
        let t = if found.len() == 1 { found.remove(0) } else { return None };
        Some(if or_none { optional(t) } else { t })
    }

    fn is_any(&self, t: &TypeExpr) -> bool {
        matches!(&t.kind, TypeExprKind::Name { path, .. } if matches!(self.said(path), Some("Any" | "object")))
    }

    /// Values that a `Json` holds as they are.
    fn is_data(&self, t: &TypeExpr) -> bool {
        match &t.kind {
            TypeExprKind::Optional(t) => self.is_data(t),
            TypeExprKind::Tuple(ts) => ts.iter().all(|t| self.is_data(t)),
            TypeExprKind::Name { path, args } if path.len() == 1 => match &*path[0].name {
                "int" | "bulat" | "float" | "desimal" | "str" | "teks" | "bool" | "logika" | "none" => args.is_empty(),
                "list" | "List" | "tuple" | "Tuple" | "Union" | "Optional" => args.iter().all(|t| self.is_data(t) || self.is_any(t)),
                "dict" | "Dict" => args.is_empty() || is(&args[0], "str") && args[1..].iter().all(|t| self.is_data(t) || self.is_any(t)),
                _ => args.is_empty() && self.data.contains(&path[0].name),
            },
            _ => false,
        }
    }

    /// `x: int | str`: a variable that gets values of both types.
    fn is_mixed(&self, t: &TypeExpr) -> bool {
        let union = match &t.kind {
            TypeExprKind::Optional(t) => self.is_mixed(t),
            TypeExprKind::Name { path, .. } => {
                let said = self.said(path);
                said == Some("Union") || said == Some("Optional") || path.len() == 1 && self.data.contains(&path[0].name)
            }
            _ => false,
        };
        union && !self.is_number(t) && self.is_data(t) && self.normal(t.clone(), false).is_none()
    }

    /// Removes an annotation that says nothing. If the type must be known, it stays and is reported.
    fn annotation(&self, ty: &mut Option<TypeExpr>, param: bool, needed: bool) {
        let Some(mut t) = ty.take_if(|t| !self.is_plain(t)) else { return };
        // `MAX: Final = 3`, `MAX: Final[int] = 3`
        if let TypeExprKind::Name { path, args } = &mut t.kind {
            if &*path[path.len() - 1].name == "Final" && args.len() < 2 && !needed {
                match args.pop() {
                    Some(a) => t = a,
                    None => return,
                }
            }
        }
        // `x: int | float`: the value stays what it is.
        if !needed && self.is_number(&t) {
            return;
        }
        *ty = match self.normal(t.clone(), param) {
            None if needed => Some(t),
            n => n,
        };
    }

    /// `note: str = None` is a `str?`.
    fn or_none(&self, ty: &mut Option<TypeExpr>, value: Option<&Expr>) {
        let none = |e: &Expr| matches!(e.kind, ExprKind::None);
        let is_field = |e: &Expr| match &e.kind {
            ExprKind::Name(n) => &**n == "field",
            ExprKind::Attr { obj, name, optional: false } => &*name.name == "field" && matches!(&obj.kind, ExprKind::Name(n) if &**n == "dataclasses"),
            _ => false,
        };
        let given = match value {
            // `field(default=None)`
            Some(Expr { kind: ExprKind::Call { callee, args }, .. }) if is_field(callee) => {
                args.iter().any(|a| a.name.as_ref().is_some_and(|n| &*n.name == "default") && none(&a.value))
            }
            e => e.is_some_and(none),
        };
        let Some(t) = ty.as_mut().filter(|_| given && !self.is_std) else { return };
        match &mut t.kind {
            TypeExprKind::Optional(_) | TypeExprKind::Weak(_) => {}
            TypeExprKind::Name { path, args } => match &*path[path.len() - 1].name {
                "Json" | "none" | "jsval" | OPEN | MIXED => {}
                "Union" => {
                    if !args.iter().any(|a| is(a, "none")) {
                        args.push(named("none", vec![], t.span));
                    }
                }
                // `_one: ClassVar[One] = None`
                "ClassVar" | "Final" => {
                    if let Some(a) = args.first_mut() {
                        let mut ty = Some(a.clone());
                        self.or_none(&mut ty, value);
                        *a = ty.unwrap_or_else(|| a.clone());
                    }
                }
                _ => *t = optional(t.clone()),
            },
            _ => *t = optional(t.clone()),
        }
    }

    /// `bound`: type parameters of the enclosing classes and functions.
    fn block(&mut self, b: &mut Block, bound: &[Ident], top: bool) {
        self.without_overloads(b);
        for s in b {
            match &mut s.kind {
                StmtKind::Func(f) => self.function(f, bound, false),
                StmtKind::Class(c) => {
                    let c = Rc::make_mut(c);
                    // `class Pair(Box[T])` has the parameter too.
                    let mut seen = vec![];
                    for b in c.bases() {
                        if let TypeExprKind::Name { args, .. } = &b.kind {
                            args.iter().for_each(|a| self.vars_of(a, &mut seen));
                        }
                    }
                    for v in seen {
                        if !c.generics.iter().any(|g| g.name == v.name) {
                            c.generics.push(v);
                        }
                    }
                    let inner: Vec<Ident> = bound.iter().chain(&c.generics).cloned().collect();
                    self.within(&inner, |t| {
                        for f in &mut c.fields {
                            if !t.is_std && f.ty.as_ref().is_some_and(|x| t.is_number(x)) {
                                f.ty = f.ty.as_ref().map(|x| t.mixed(x.span));
                                continue;
                            }
                            let had = f.ty.is_some();
                            t.annotation(&mut f.ty, false, true);
                            if f.ty.as_ref().is_some_and(|x| t.normal(x.clone(), false).is_none()) {
                                f.ty = None;
                            }
                            if had && f.ty.is_none() {
                                f.ty = Some(named(OPEN, vec![], f.name.span));
                            }
                            t.or_none(&mut f.ty, f.default.as_ref());
                        }
                        c.consts.iter_mut().for_each(|x| t.annotation(&mut x.1, false, false));
                        t.methods(&mut c.methods, &inner);
                    });
                }
                StmtKind::Enum(e) => {
                    let e = Rc::make_mut(e);
                    self.methods(&mut e.methods, bound);
                }
                StmtKind::Extend(e) => self.methods(&mut Rc::make_mut(e).methods, bound),
                StmtKind::Decl { ty: Some(ty), target, .. } if matches!(target.kind, ExprKind::Name(_)) && !self.is_std && self.is_mixed(ty) => {
                    self.mixes.set(true);
                    *ty = named(MIXED, vec![], ty.span);
                }
                StmtKind::Decl { ty, value, .. } => {
                    self.annotation(ty, false, value.is_none());
                    self.or_none(ty, value.as_ref());
                }
                _ => {}
            }
            blocks_mut(s, &mut |b| self.block(b, bound, false));
        }
        let _ = top;
    }

    fn methods(&mut self, fs: &mut Vec<Rc<FuncDef>>, bound: &[Ident]) {
        fs.retain(|f| !self.is_overload(f));
        fs.iter_mut().for_each(|f| self.function(f, bound, true));
    }

    /// A method without a value tells nothing with `-> Iterable[int]`: one that overrides it may return a list.
    fn function(&mut self, f: &mut Rc<FuncDef>, bound: &[Ident], method: bool) {
        let f = Rc::make_mut(f);
        let inner: Vec<Ident> = bound.iter().chain(&f.generics).cloned().collect();
        self.within(&inner, |t| {
            for p in &mut f.params {
                if let Some(n) = p.ty.as_ref().and_then(|ty| t.class_of(ty)).filter(|n| inner.iter().any(|g| g.name == *n)) {
                    t.classes.insert(p.name.span, n);
                }
                t.annotation(&mut p.ty, true, false);
                t.or_none(&mut p.ty, p.default.as_ref());
            }
            let does = f.body.marks().own;
            if does.has(Mark::YIELD) || !method && !does.has(Mark::RESULT) {
                f.ret.iter_mut().for_each(|r| t.stream(r));
            }
            // `-> int | float` is `float`, but not if the function makes ints on purpose.
            if f.ret.as_ref().is_some_and(|r| t.is_number(r)) && crate::numbers::returns_both(f) {
                f.ret = None;
            }
            t.annotation(&mut f.ret, false, false);
            if does.has(Mark::TYPED | Mark::FUNC | Mark::TYPE) {
                t.block(&mut f.body, &inner, false);
            }
        });
    }

    /// `-> Iterable[int]` of a generator. Another function may return a list. In the same way `Generator[int, str, None]`
    /// tells what this one yields.
    fn stream(&self, t: &mut TypeExpr) {
        if let TypeExprKind::Name { path, args } = &mut t.kind {
            if self.said(path) == Some("Iterable") || gets_values(path, args) {
                *path = vec![Ident { name: "iter".into(), span: t.span }];
                args.truncate(1);
            }
        }
    }

    /// Runs `f` while these names are types.
    fn within(&mut self, bound: &[Ident], f: impl FnOnce(&mut Self)) {
        let hidden: Vec<Name> = bound.iter().filter_map(|g| self.vars.take(&g.name)).collect();
        f(self);
        self.vars.extend(hidden);
    }

    fn vars_of(&self, t: &TypeExpr, out: &mut Vec<Ident>) {
        if let TypeExprKind::Name { path, args } = &t.kind {
            if path.len() == 1 && self.vars.contains(&path[0].name) && !out.iter().any(|v| v.name == path[0].name) {
                out.push(path[0].clone());
            }
            args.iter().for_each(|a| self.vars_of(a, out));
        }
    }

    fn is_overload(&self, f: &FuncDef) -> bool {
        f.decorators.iter().any(|d| self.names.get(&*d.path()) == Some(&"overload"))
    }

    /// `@overload def f(x: int) -> int: ...` only describes the function that follows.
    fn without_overloads(&self, b: &mut Block) {
        b.retain(|s| !matches!(&s.kind, StmtKind::Func(f) if self.is_overload(f)));
    }

    // ----------------------------------------------------------- protocols

    /// In Python a class fits a protocol when it has the methods. Here it gets the protocol as its
    /// base class if it has no other one; parameters accept everything else that fits.
    fn protocols(&mut self, body: &mut Block, mods: &[Parsed], imports: &HashMap<Span, ModId>) {
        let mut found: Vec<(Ident, Rc<ClassDef>)> = vec![];
        for s in body.iter() {
            match &s.kind {
                StmtKind::Class(c) if c.protocol => found.push((c.name.clone(), c.clone())),
                StmtKind::Import(Import::From { names, .. }) => {
                    let Some(m) = imports.get(&s.span) else { continue };
                    for t in &mods[m.0 as usize].ast.body {
                        let StmtKind::Class(c) = &t.kind else { continue };
                        for (n, alias) in names.iter().filter(|n| c.protocol && n.0.name == c.name.name) {
                            found.push((alias.as_ref().unwrap_or(n).clone(), c.clone()));
                        }
                    }
                }
                _ => {}
            }
        }
        if found.is_empty() {
            return;
        }
        let several = mods.iter().any(|m| !m.is_std);
        let mut by_fields = HashSet::default();
        for (name, p) in &mut found {
            if let Some(new) = with_properties(p, body) {
                let own = body.iter_mut().find_map(|s| if let StmtKind::Class(c) = &mut s.kind { (c.span == p.span).then_some(c) } else { None });
                own.into_iter().for_each(|c| *c = new.clone());
                self.loose.insert(name.name.clone());
                by_fields.insert(name.name.clone());
                *p = new;
            }
        }
        let strict = |p: &ClassDef| p.fields.is_empty() && p.generics.is_empty();
        self.loose.extend(found.iter().filter(|p| several || !strict(&p.1)).map(|p| p.0.name.clone()));
        let classes: HashMap<Name, Rc<ClassDef>> =
            body.iter().filter_map(|s| if let StmtKind::Class(c) = &s.kind { Some((c.name.name.clone(), c.clone())) } else { None }).collect();
        let bases_of = |c: &ClassDef| {
            let known = |b: &TypeExpr| match &b.kind {
                TypeExprKind::Name { path, .. } if path.len() == 1 => classes.get(&path[0].name).cloned(),
                _ => None,
            };
            c.bases().filter_map(known).collect::<Vec<_>>()
        };
        for s in body.iter_mut() {
            let StmtKind::Class(c) = &mut s.kind else { continue };
            if c.protocol {
                continue;
            }
            for (name, p) in &found {
                let mut line = vec![c.clone()];
                let mut at = 0;
                while at < line.len() && line.len() < 50 {
                    line.extend(bases_of(&line[at]));
                    at += 1;
                }
                let derived = line.iter().any(|c| c.bases().any(|b| is(b, &name.name)));
                if derived && by_fields.contains(&name.name) {
                    declare(Rc::make_mut(c), p);
                }
                let fits = |m: &FuncDef| match is_property(m) {
                    true => has_attribute(&line, &m.name.name, m.ret.as_ref()),
                    false => line.iter().flat_map(|c| &c.methods).any(|own| own.name.name == m.name.name && own.params.len() == m.params.len()),
                };
                if derived || p.methods.is_empty() || !p.methods.iter().all(|m| fits(m)) {
                    continue;
                }
                // These have no other base class.
                let special = c.bases().any(|b| matches!(&b.kind, TypeExprKind::Name { path, .. }
                    if matches!(&*path[path.len() - 1].name, "NamedTuple" | "Enum" | "IntEnum" | "StrEnum" | "Flag" | "IntFlag")));
                if !c.is_struct && !special && strict(p) {
                    let protocol = named(&name.name, vec![], c.name.span);
                    let c = Rc::make_mut(c);
                    match c.base {
                        Some(_) => c.more.push(protocol),
                        None => c.base = Some(protocol),
                    }
                    declare(c, p);
                } else {
                    self.loose.insert(name.name.clone());
                }
            }
        }
    }
}

fn is_property(m: &FuncDef) -> bool {
    m.decorators.iter().any(|d| d.path() == "property")
}

/// `name: str` in a protocol whose objects stand in a list or a field becomes a property without a body, as
/// `attr_props.rs` lets attributes stand for properties. None: parameters take everything that fits anyway.
fn with_properties(p: &Rc<ClassDef>, body: &Block) -> Option<Rc<ClassDef>> {
    if p.fields.is_empty() || !p.generics.is_empty() || p.fields.iter().any(|f| f.default.is_some()) || !is_stored(body, &p.name.name) {
        return None;
    }
    let mut new = (**p).clone();
    for f in std::mem::take(&mut new.fields) {
        let at = f.name.span;
        let mut m = crate::decorate::method(&f.name.name, vec![crate::decorate::param("self", None, at)], None, vec![Stmt { kind: StmtKind::Pass, span: at }], at);
        let def = Rc::make_mut(&mut m);
        def.ret = f.ty;
        def.decorators = ["property", "abstractmethod"].map(|n| Decorator { expr: crate::decorate::name(n, at), span: at }).into();
        new.methods.push(m);
    }
    // A class that names the protocol itself may leave something out.
    let derived = |c: &ClassDef| c.bases().any(|b| matches!(&b.kind, TypeExprKind::Name { path, .. } if path[path.len() - 1].name == p.name.name));
    let all = body.iter().filter_map(|s| if let StmtKind::Class(c) = &s.kind { Some(c) } else { None });
    let has_all = |c: &Rc<ClassDef>| p.fields.iter().all(|f| has_attribute(std::slice::from_ref(c), &f.name.name, f.ty.as_ref()));
    all.filter(|c| derived(c)).all(has_all).then(|| Rc::new(new))
}

/// The type stands somewhere else than alone behind a parameter: `stages: list[Stage]`.
fn is_stored(body: &Block, name: &str) -> bool {
    let mut all = 0;
    crate::unite::each_type(&mut body.clone(), false, &mut |t| all += usize::from(is(t, name)));
    all > alone(body, name)
}

/// How often the type stands alone behind a parameter or as a base class.
fn alone(b: &Block, name: &str) -> usize {
    let one = |f: &FuncDef| f.params.iter().filter(|p| p.ty.as_ref().is_some_and(|t| is(t, name))).count() + alone(&f.body, name);
    let count = |s: &Stmt| match &s.kind {
        StmtKind::Func(f) => one(f),
        StmtKind::Class(c) => c.methods.iter().map(|m| one(m)).sum::<usize>() + c.bases().filter(|b| is(b, name)).count(),
        _ => scan::child_blocks(s).map(|b| alone(b, name)).sum(),
    };
    b.iter().map(count).sum()
}

/// `self.name = name` in a class below a protocol with `name`: the field is the class's own, see `attr_props.rs`.
fn declare(c: &mut ClassDef, p: &ClassDef) {
    for m in p.methods.iter().filter(|m| is_property(m)) {
        let n = &m.name.name;
        let said = c.fields.iter().any(|f| f.name.name == *n) || c.consts.iter().any(|x| x.0.name == *n) || c.methods.iter().any(|m| m.name.name == *n);
        if let (false, Some(at)) = (said, set_by(c).into_iter().find(|f| f.0 == *n).map(|f| f.1)) {
            c.fields.push(FieldDef { name: crate::decorate::ident(n.clone(), at), ty: m.ret.clone(), default: None });
        }
    }
}

/// What the methods of a class with an `__init__` give to `self`, and whether that is surely a `float`.
fn set_by(c: &ClassDef) -> Vec<(Name, Span, bool)> {
    fn sets(f: &FuncDef, b: &Block, out: &mut Vec<(Name, Span, bool)>) {
        let float = |e: &Expr| match &e.kind {
            ExprKind::Float(_) => true,
            ExprKind::Name(n) => f.params.iter().any(|p| p.name.name == *n && p.ty.as_ref().is_some_and(|t| is(t, "float"))),
            _ => false,
        };
        let mut one = |t: &Expr, float: bool| {
            if let ExprKind::Attr { obj, name, .. } = &t.kind {
                if matches!(&obj.kind, ExprKind::Name(n) if &**n == "self") {
                    out.push((name.name.clone(), name.span, float));
                }
            }
        };
        for s in b {
            match &s.kind {
                StmtKind::Decl { target, ty, .. } => one(target, ty.as_ref().is_some_and(|t| is(t, "float"))),
                StmtKind::Assign { targets, value } => targets.iter().for_each(|t| match (&t.kind, &value.kind) {
                    (ExprKind::Tuple(ts), ExprKind::Tuple(vs)) if ts.len() == vs.len() => ts.iter().zip(vs).for_each(|(t, v)| one(t, float(v))),
                    (ExprKind::Tuple(ts), _) => ts.iter().for_each(|t| one(t, false)),
                    _ => one(t, float(value)),
                }),
                _ => {}
            }
        }
        b.iter().flat_map(scan::child_blocks).for_each(|b| sets(f, b, out));
    }
    let mut out = vec![];
    if c.methods.iter().any(|m| &*m.name.name == "__init__") {
        c.methods.iter().for_each(|m| sets(m, &m.body, &mut out));
    }
    out
}

/// Objects of the class have the attribute `name`. `line`: the class and those above it. An `int` is no `float` here,
/// for it is shown in another way.
fn has_attribute(line: &[Rc<ClassDef>], name: &Name, ty: Option<&TypeExpr>) -> bool {
    let float = |t: Option<&TypeExpr>| t.is_some_and(|t| is(t, "float"));
    let fits = |t: Option<&TypeExpr>| !float(ty) || float(t);
    line.iter().any(|c| {
        c.fields.iter().any(|f| f.name.name == *name && fits(f.ty.as_ref()))
            || c.consts.iter().any(|x| x.0.name == *name && fits(x.1.as_ref()))
            || c.methods.iter().any(|m| m.name.name == *name && is_property(m) && fits(m.ret.as_ref()))
            || set_by(c).iter().any(|(n, _, is_float)| n == name && (*is_float || !float(ty)))
    })
}
