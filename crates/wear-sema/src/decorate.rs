//! Decorators. Those of Python's library are reduced to the bare names that `decls.rs` knows
//! (`static`, `property`, `setter`, `abstract`, `cache`, `frozen`) or to methods written here; the
//! others are functions of the program and become ordinary calls:
//!
//! ```text
//! @timer                                 def f.raw(n: int) -> int: ...
//! def f(n: int = 1) -> int: ...     =>   const f.decorated = timer.f(f.raw)
//!                                        def f(n: int = 1): return f.decorated(n)
//! ```
//!
//! `timer.f` is a copy of `timer` made for the parameters of `f`, so that its inner
//! `def wrapper(*args, **kwargs)` gets parameters with types.
//!
//! A function with `*args` or `**options` of its own stays as it is: `f = timer(f)` stands behind it.

use crate::modules::{ModId, Parsed};
use crate::rebind::MARK;
use crate::scan::{self, Name};
mod as_given;
mod counted;
mod partial;
mod recursion;
mod tasks;
mod second_name;
mod two_ways;
pub use counted::{caches_name, count_all};
pub use second_name::second_names;

use wear_syntax::map::{HashMap, HashSet};
use std::rc::Rc;
use wear_syntax::ast::*;
use wear_syntax::diag::Diag;
use wear_syntax::source::Span;

/// What a name of the module stands for, as far as decorators care.
#[derive(Clone)]
enum What {
    Func,
    Class,
    /// Something else that is defined here.
    Value,
    /// Imported from a file of the program, under this name there.
    From(ModId, Name),
    Module(ModId),
    /// `from functools import cache as memo`
    Std(Name),
    StdModule,
}

/// Where a decorated function stands.
#[derive(Clone, Copy)]
enum Place<'c> {
    Module,
    Nested,
    Method(&'c ClassInfo),
}

struct ClassInfo {
    /// `Stack[T]`; none for `extend` and `enum`, whose methods cannot be moved out.
    ty: Option<TypeExpr>,
    generics: Vec<Ident>,
    is_class: bool,
}

/// A field that takes part in the methods of a `@dataclass`.
#[derive(Clone)]
struct DataField {
    name: Ident,
    /// None when the class stands in another file, where the type may mean something else.
    ty: Option<TypeExpr>,
    default: Option<Expr>,
    repr: bool,
    compare: bool,
    /// `field(init=False)`
    init: bool,
    /// `kw_only`: the constructor takes it only by name.
    named: bool,
}

enum PostInit {
    Inline(Block),
    /// It returns early, or stands in another file.
    Call,
}

const KNOWN: &[&str] = &[
    "static",
    "staticmethod",
    "classmethod",
    "property",
    "abstractmethod",
    "override",
    "final",
    "wraps",
    "cache",
    "cached_property",
    "lru_cache",
    "contextmanager",
    "asynccontextmanager",
    "dataclass",
    "total_ordering",
    "runtime_checkable",
];

/// Names of Python's library that mean something only where a decorator, a base class or a type is
/// written. `from functools import cache` is fine although nothing can call `cache`.
pub const PYTHON_NAMES: &[&str] = &[
    "ABC",
    "ABCMeta",
    "abstractmethod",
    "Any",
    "AnyStr",
    "AbstractSet",
    "Collection",
    "Container",
    "Hashable",
    "LiteralString",
    "Literal",
    "Mapping",
    "MutableMapping",
    "MutableSequence",
    "MutableSet",
    "Never",
    "NewType",
    "NoReturn",
    "overload",
    "cast",
    "Reversible",
    "Self",
    "Sequence",
    "Sized",
    "SupportsAbs",
    "SupportsFloat",
    "SupportsIndex",
    "SupportsInt",
    "SupportsRound",
    "Text",
    "Type",
    "TypeAlias",
    "TYPE_CHECKING",
    "Annotated",
    "asdict",
    "astuple",
    "fields",
    "is_dataclass",
    "replace",
    "cache",
    "cached_property",
    "Callable",
    "ClassVar",
    "contextmanager",
    "asynccontextmanager",
    "suppress",
    "KW_ONLY",
    "itemgetter",
    "attrgetter",
    "methodcaller",
    "auto",
    "Concatenate",
    "dataclass",
    "Enum",
    "field",
    "Flag",
    "final",
    "Final",
    "Generic",
    "IntEnum",
    "IntFlag",
    "lru_cache",
    "NamedTuple",
    "namedtuple",
    "override",
    "ParamSpec",
    "partial",
    "Protocol",
    "runtime_checkable",
    "singledispatch",
    "StrEnum",
    "total_ordering",
    "Tuple",
    "TypeAlias",
    "TypeVar",
    "Union",
    "unique",
    "update_wrapper",
    "wraps",
];

/// Simplifies the decorators of a module that has been parsed and whose imports are loaded.
/// Whether `**kwargs` of inner functions were left out, see `ParseOptions::keep_names`, and whether they are missed.
pub fn run(mods: &mut [Parsed], ast: &mut Module, imports: &mut HashMap<Span, ModId>, keep_names: bool, diags: &mut Vec<Diag>) -> (bool, bool) {
    let mut own: HashMap<Name, What> = HashMap::default();
    let mut tasks = false;
    for s in &ast.body {
        if let StmtKind::Import(i) = &s.kind {
            if let Some(&m) = imports.get(&s.span) {
                let module = &mods[m.0 as usize];
                tasks |= module.is_std && matches!(&*module.name, "multiprocessing" | "pool" | "dummy" | "futures");
                imported(mods, m, i, &mut own);
            }
        }
    }
    for (n, _) in scan::plain_locals(&ast.body, &[], true) {
        own.insert(n, What::Value);
    }
    for s in &ast.body {
        match &s.kind {
            StmtKind::Func(f) => own.insert(f.name.name.clone(), What::Func),
            StmtKind::Class(c) => own.insert(c.name.name.clone(), What::Class),
            _ => None,
        };
    }
    let mut funcs = HashMap::default();
    let mut classes = HashMap::default();
    for s in &ast.body {
        if let StmtKind::Class(c) = &s.kind {
            classes.insert(c.name.name.clone(), c.clone());
        }
        if let StmtKind::Func(f) = &s.kind {
            funcs.insert(f.name.name.clone(), f.clone());
        }
    }
    let mut p = Pass { mods, imports, diags, own, scopes: vec![funcs], classes, extra: vec![], data: HashMap::default(), roots: HashMap::default(), posts: HashMap::default(), with_init: HashSet::default(), enum_bases: HashMap::default(), copied: vec![], inside: vec![], locals: vec![], makers: vec![], keep_names, drops_names: false, misses_names: false, calls: as_given::calls(&ast.body), slots: vec![], count: 0, tasks, attrs: Default::default(), replaced: vec![] };
    let mut body = std::mem::take(&mut ast.body);
    p.partial_defs(&[], &mut body, true);
    p.block(&mut body, true);
    body.append(&mut p.extra);
    body.splice(0..0, std::mem::take(&mut p.makers));
    crate::func_attrs::everywhere(&mut body, &p.attrs);
    crate::replaced_classes::uses(&mut body, &p.replaced);
    ast.body = body;
    (p.drops_names, p.misses_names)
}

fn imported(mods: &[Parsed], m: ModId, i: &Import, own: &mut HashMap<Name, What>) {
    let module = &mods[m.0 as usize];
    let what = |n: &Name| if module.is_std { What::Std(n.clone()) } else { What::From(m, n.clone()) };
    match i {
        Import::Module { path, alias } => {
            if let Some(n) = alias.as_ref().or(path.last()) {
                own.insert(n.name.clone(), if module.is_std { What::StdModule } else { What::Module(m) });
            }
        }
        Import::From { names, .. } if !names.is_empty() => {
            for (n, alias) in names {
                own.insert(alias.as_ref().unwrap_or(n).name.clone(), what(&n.name));
            }
        }
        _ => {
            if module.is_std && module.name == "functools" {
                own.insert("partial".into(), what(&"partial".into()));
            }
            for s in &module.ast.body {
                let n = match &s.kind {
                    StmtKind::Func(f) => &f.name.name,
                    StmtKind::Class(c) => &c.name.name,
                    _ => continue,
                };
                own.insert(n.clone(), what(n));
            }
        }
    }
}

struct Pass<'a> {
    mods: &'a mut [Parsed],
    imports: &'a mut HashMap<Span, ModId>,
    diags: &'a mut Vec<Diag>,
    own: HashMap<Name, What>,
    /// Functions of the module and of the enclosing blocks.
    scopes: Vec<HashMap<Name, Rc<FuncDef>>>,
    /// Classes of the module.
    classes: HashMap<Name, Rc<ClassDef>>,
    /// Definitions to add at the end of the module.
    extra: Block,
    /// Fields of the data classes of this module, those of the base classes first.
    data: HashMap<Name, Vec<DataField>>,
    /// The first data class each of them inherits from: overrides of `__eq__` take that type.
    roots: HashMap<Name, TypeExpr>,
    /// What `__post_init__` does in the classes of this module, own or inherited.
    posts: HashMap<Name, Block>,
    /// Classes of this module that have an `__init__`.
    with_init: HashSet<Name>,
    /// `class Shown(Enum)` without members, and its methods: other enums inherit them.
    enum_bases: HashMap<Name, (crate::enums::Kind, Vec<Rc<FuncDef>>)>,
    /// Local functions that were copied as decorators.
    copied: Vec<Name>,
    /// Names of the functions whose bodies, or copies of them, are being worked on.
    inside: Vec<Span>,
    /// Variables of the functions, lambdas and comprehensions around this place
    locals: Vec<HashSet<Name>>,
    /// Functions that make a `partial`, to add in front of the module
    makers: Block,
    keep_names: bool,
    drops_names: bool,
    /// A wrapper reads the `**kwargs` that the parser has dropped, and some call gives it names.
    misses_names: bool,
    calls: HashMap<Name, as_given::Calls>,
    /// Of local functions that call themselves
    slots: Vec<recursion::Slot>,
    count: u32,
    /// The module works with other processes.
    tasks: bool,
    /// What the wrappers of decorated functions keep, see `func_attrs.rs`.
    attrs: crate::func_attrs::Attrs,
    /// Classes whose names stand for what a decorator gives, see `replaced_classes.rs`.
    replaced: Vec<Name>,
}

/// The function a decorator names.
enum Target {
    Known(Name),
    /// A function whose source is there: it can be copied. The module is none for this one.
    Func(Rc<FuncDef>, Option<ModId>, bool),
    /// Only its value counts. The flag: it is a class, whose objects are called.
    Value(bool),
    Unknown,
}

// ------------------------------------------------------------ building blocks

pub fn name(n: &str, span: Span) -> Expr {
    Expr { kind: ExprKind::Name(n.into()), span }
}
pub fn ident(n: impl Into<Name>, span: Span) -> Ident {
    Ident { name: n.into(), span }
}
pub fn call(callee: Expr, args: Vec<Expr>, span: Span) -> Expr {
    let args = args.into_iter().map(|value| Arg { name: None, value }).collect();
    Expr { kind: ExprKind::Call { callee: Box::new(callee), args }, span }
}
pub fn attr(obj: &str, field: &Ident, span: Span) -> Expr {
    let obj = Box::new(name(obj, span));
    Expr { kind: ExprKind::Attr { obj, name: ident(field.name.clone(), span), optional: false }, span }
}
pub fn stmt(kind: StmtKind, span: Span) -> Stmt {
    Stmt { kind, span }
}
pub fn named_type(n: &str, span: Span) -> TypeExpr {
    TypeExpr { kind: TypeExprKind::Name { path: vec![ident(n, span)], args: vec![] }, span }
}
pub fn param(n: impl Into<Name>, ty: Option<TypeExpr>, span: Span) -> Param {
    Param { name: ident(n, span), ty, default: None, star: false, named: false, rest: false }
}
/// A method that the source does not contain: its name stands where the class has its own.
pub fn method(n: &str, params: Vec<Param>, ret: Option<&str>, body: impl Into<Code>, span: Span) -> Rc<FuncDef> {
    Rc::new(FuncDef {
        name: ident(n, span),
        generics: vec![],
        params,
        ret: ret.map(|r| named_type(r, span)),
        body: body.into(),
        export: false,
        is_async: false,
        decorators: vec![],
        cls: None,
        doc: None,
        span,
    })
}

fn is_type(t: &TypeExpr, n: &str) -> bool {
    matches!(&t.kind, TypeExprKind::Name { path, .. } if &*path[path.len() - 1].name == n)
}

/// The type of a field that is written `Any`: its uses tell.
pub const OPEN: &str = "__Any";

pub use recursion::is_slot;

pub fn is_any(t: &TypeExpr) -> bool {
    matches!(&t.kind, TypeExprKind::Name { path, .. } if &*path[0].name == OPEN)
}

/// `class Point(NamedTuple)` is a frozen `struct` that can also be used like a tuple.
fn named_tuple(c: &mut ClassDef) {
    let at = c.name.span;
    c.base = None;
    c.is_struct = true;
    let yes = |n: &str| Arg { name: Some(ident(n, at)), value: Expr { kind: ExprKind::Bool(true), span: at } };
    let options = ExprKind::Call { callee: Box::new(name("dataclass", at)), args: vec![yes("frozen"), yes("order")] };
    c.decorators.push(Decorator { expr: Expr { kind: options, span: at }, span: at });
    // `SCALE = 10` without a type belongs to the class.
    let fields: Vec<Ident> = c.fields.iter().filter(|f| f.ty.as_ref().is_some_and(|t| !is_type(t, "ClassVar"))).map(|f| f.name.clone()).collect();
    let parts = fields.iter().map(|f| attr("self", f, at)).collect();
    let all = Expr { kind: ExprKind::Tuple(parts), span: at };
    let len = Expr { kind: ExprKind::Int(fields.len() as u64), span: at };
    c.methods.push(method("__len__", vec![param("self", None, at)], None, vec![stmt(StmtKind::Return(Some(len)), at)], at));
    c.methods.push(method("__tuple__", vec![param("self", None, at)], None, vec![stmt(StmtKind::Return(Some(all)), at)], at));
    // `Point._make(row)`: `x, y = row` and `return Point(x, y)`.
    let names: Vec<Expr> = fields.iter().map(|f| name(&f.name, at)).collect();
    if !names.is_empty() {
        let parts = Expr { kind: ExprKind::Tuple(names.clone()), span: at };
        let take = StmtKind::Assign { targets: vec![parts], value: name("__row", at) };
        let made = StmtKind::Return(Some(call(name(&c.name.name, at), names, at)));
        let mut make = method("_make", vec![param("__row", None, at)], None, vec![stmt(take, at), stmt(made, at)], at);
        if let Some(m) = Rc::get_mut(&mut make) {
            m.decorators.push(Decorator { expr: name("staticmethod", at), span: at });
        }
        c.methods.push(make);
    }
    let names = fields.iter().map(|f| Expr { kind: ExprKind::Str(f.name.into()), span: at }).collect();
    let names = Expr { kind: ExprKind::Tuple(names), span: at };
    c.fields.push(FieldDef { name: ident("_fields", at), ty: Some(named_type("ClassVar", at)), default: Some(names) });
}

/// The function of `@contextmanager` stops at its `yield` while the block of `with` runs:
///
/// ```text
/// def f(a):                 def f(a):
///     x                         __thrown = __Thrown()
///     try: yield b              def __steps():
///     finally: y        =>          x
///                                   try: { yield b; __thrown.check() }
///                                   finally: y
///                               return __Passing(__steps(), __thrown)
/// ```
///
/// With an `except` around the `yield` it is a `__Context`, which may end the error of the block. With
/// `@asynccontextmanager` the steps are `async`, and so are the methods of the object.
fn context_manager(f: &mut FuncDef) {
    fn yields(b: &Block) -> bool {
        b.iter().any(|s| matches!(s.kind, StmtKind::Yield(_)) || crate::scan::child_blocks(s).any(yields))
    }
    fn returns(b: &Block) -> bool {
        b.iter().any(|s| matches!(s.kind, StmtKind::Return(_)) || crate::scan::child_blocks(s).any(returns))
    }
    fn swallows(b: &Block) -> bool {
        b.iter().any(|s| match &s.kind {
            StmtKind::Try { body, handlers, .. } if yields(body) => {
                handlers.iter().any(|h| returns(&h.body) || !matches!(h.body.last().map(|s| &s.kind), Some(StmtKind::Raise(..)))) || swallows(body)
            }
            _ => crate::scan::child_blocks(s).any(swallows),
        })
    }
    fn check(b: &mut Block, some: &mut bool) {
        for mut s in std::mem::take(b) {
            blocks_mut(&mut s, &mut |b| check(b, some));
            let span = s.span;
            let stops = match &mut s.kind {
                StmtKind::Yield(e) => {
                    *some |= e.is_some();
                    e.get_or_insert(Expr { kind: ExprKind::Bool(true), span });
                    true
                }
                _ => false,
            };
            b.push(s);
            if stops {
                b.push(stmt(StmtKind::Expr(call(attr("__thrown", &ident("check", span), span), vec![], span)), span));
            }
        }
    }
    let at = f.name.span;
    let mut some = false;
    let mut body = std::mem::take(&mut f.body);
    let is_async = std::mem::take(&mut f.is_async);
    let class = match (swallows(&body), is_async) {
        (true, false) => "__Context",
        (false, false) => "__Passing",
        (true, true) => "__AsyncContext",
        (false, true) => "__AsyncPassing",
    };
    check(&mut body, &mut some);
    let mut steps = method("__steps", vec![], None, body, at);
    if let Some(s) = Rc::get_mut(&mut steps) {
        s.is_async = is_async;
        if some {
            s.ret = f.ret.clone();
        }
    }
    f.ret = None;
    let assign = StmtKind::Assign { targets: vec![name("__thrown", at)], value: call(name("__Thrown", at), vec![], at) };
    let object = call(name(class, at), vec![call(name("__steps", at), vec![], at), name("__thrown", at)], at);
    f.body = vec![stmt(assign, at), stmt(StmtKind::Func(steps), at), stmt(StmtKind::Return(Some(object)), at)].into();
}

/// `def __exit__(self, kind, error, trace)`: `kind` is a class in Python. Questions about it become
/// questions about `error`; as a value it is the name of the class.
fn exit_method(f: &mut FuncDef) {
    let at = f.name.span;
    if let [_, args] = &f.params[..] {
        if args.star {
            let all = args.name.name.clone();
            let is_all = |e: &Expr| matches!(&e.kind, ExprKind::Name(n) if *n == all);
            let mut names = ["__kind", "__error", "__trace"].map(Name::from);
            // `kind, error, trace = args` gives them their names.
            let three = |s: &Stmt| match &s.kind {
                StmtKind::Assign { targets, value } if is_all(value) => match &targets[..] {
                    [Expr { kind: ExprKind::Tuple(ts), .. }] if ts.len() == 3 => <[Name; 3]>::try_from(ts.iter().filter_map(plain_name).collect::<Vec<_>>()).ok(),
                    _ => None,
                },
                _ => None,
            };
            if let Some((i, found)) = f.body.iter().enumerate().find_map(|(i, s)| Some((i, three(s)?))) {
                if found[0] != found[1] && found[0] != found[2] && found[1] != found[2] {
                    names = found;
                    f.body[i].kind = StmtKind::Pass;
                }
            }
            let names = &names;
            f.params.truncate(1);
            f.params.extend(names.iter().map(|n| param(n.clone(), None, at)));
            rewrite(&mut f.body, &mut |e| {
                let span = e.span;
                match &mut e.kind {
                    ExprKind::Index { obj, index } if is_all(obj) => {
                        let at = match &index.kind {
                            ExprKind::Int(i) => usize::try_from(*i).ok(),
                            _ => None,
                        };
                        if let Some(n) = at.and_then(|i| names.get(i)) {
                            *e = name(n, span);
                        }
                    }
                    ExprKind::Name(n) if *n == all => e.kind = ExprKind::Tuple(names.iter().map(|n| name(n, span)).collect()),
                    _ => {}
                }
            });
        }
    }
    let [_, kind, error, trace] = &mut f.params[..] else { return };
    for p in [&mut *kind, &mut *error, &mut *trace] {
        p.ty = None;
    }
    if matches!(&*error.name.name, "_" | "__") {
        error.name.name = "__error".into();
    }
    let (kind, error) = (kind.name.name.clone(), error.name.name.clone());
    let is_kind = |e: &Expr| matches!(&e.kind, ExprKind::Name(n) if *n == kind);
    let known = |span: Span| {
        let none = Expr { kind: ExprKind::None, span };
        Expr { kind: ExprKind::Compare(Box::new(name(&error, span)), vec![(CmpOp::IsNot, none)]), span }
    };
    let test = |e: &mut Expr| {
        if is_kind(e) {
            *e = known(e.span);
        }
    };
    fn conditions(b: &mut Block, f: &mut dyn FnMut(&mut Expr)) {
        for s in b {
            match &mut s.kind {
                StmtKind::If { branches, .. } => branches.iter_mut().for_each(|b| f(&mut b.0)),
                StmtKind::While { cond, .. } => f(cond),
                _ => {}
            }
            blocks_mut(s, &mut |b| conditions(b, f));
        }
    }
    conditions(&mut f.body, &mut |e| test(e));
    rewrite(&mut f.body, &mut |e| {
        let span = e.span;
        match &mut e.kind {
            ExprKind::Not(a) => test(a),
            ExprKind::Cond { cond, .. } => test(cond),
            ExprKind::And(a, b) | ExprKind::Or(a, b) => {
                test(a);
                test(b);
            }
            ExprKind::Compare(a, rest) if is_kind(a) && rest.len() == 1 => {
                if matches!(rest[0].1.kind, ExprKind::None) {
                    **a = name(&error, span);
                } else {
                    let same = ExprKind::Compare(Box::new(call(name("type", span), vec![name(&error, span)], span)), std::mem::take(rest));
                    e.kind = ExprKind::And(Box::new(known(span)), Box::new(Expr { kind: same, span }));
                }
            }
            ExprKind::Call { callee, args } if matches!(&callee.kind, ExprKind::Name(n) if &**n == "issubclass") => {
                if args.len() == 2 && is_kind(&args[0].value) {
                    **callee = name("isinstance", span);
                    args[0].value = name(&error, span);
                }
            }
            ExprKind::Attr { obj, name: n, .. } if &*n.name == "__name__" && is_kind(obj) => {
                **obj = call(name("type", span), vec![name(&error, span)], span);
            }
            _ => {}
        }
    });
}

fn plain_name(e: &Expr) -> Option<Name> {
    if let ExprKind::Name(n) = &e.kind { Some(n.clone()) } else { None }
}

/// `Callable`, `Any`, `object`: says nothing about the type.
pub fn is_open(path: &[Ident]) -> bool {
    matches!(&*path[path.len() - 1].name, "Callable" | "Any" | "object")
}

fn open_type(t: &TypeExpr) -> bool {
    matches!(&t.kind, TypeExprKind::Name { path, .. } if is_open(path))
}

fn base_name(t: &TypeExpr) -> Option<&Name> {
    match &t.kind {
        TypeExprKind::Name { path, args } if path.len() == 1 && args.is_empty() => Some(&path[0].name),
        _ => None,
    }
}

/// The type of a call of the function, if it is annotated: a coroutine for `async def`.
fn call_type(f: &FuncDef) -> Option<TypeExpr> {
    let t = f.ret.clone()?;
    if !f.is_async || scan::yields(&f.body) {
        return Some(t);
    }
    let span = t.span;
    Some(TypeExpr { kind: TypeExprKind::Name { path: vec![ident("coroutine", span)], args: vec![t] }, span })
}

pub fn no_result(f: &FuncDef) -> bool {
    match &f.ret {
        _ if f.is_async => false,
        Some(t) => matches!(&t.kind, TypeExprKind::Name { path, .. } if path.len() == 1 && matches!(&*path[0].name, "none" | "void" | "None" | "kosong")),
        None => !scan::returns_value(&f.body) && !scan::yields(&f.body),
    }
}

/// `name(...)` occurs in the block, nested functions excluded.
fn block_calls(b: &Block, name: &str) -> bool {
    b.iter().any(|s| {
        scan::stmt_exprs(s).any(|e| scan::calls_name(e, name)) || scan::child_blocks(s).any(|b| block_calls(b, name))
    })
}

/// `def f(self): ...` that only has to be there.
fn is_stub(b: &Block) -> bool {
    b.iter().all(|s| match &s.kind {
        StmtKind::Pass => true,
        StmtKind::Expr(e) => matches!(e.kind, ExprKind::Str(_)),
        _ => false,
    })
}

// ------------------------------------------------------- walking the program

/// Calls `f` for every direct part of an expression.
pub fn parts_mut(e: &mut Expr, f: &mut dyn FnMut(&mut Expr)) {
    let clause = |c: &mut CompClause, f: &mut dyn FnMut(&mut Expr)| match c {
        CompClause::For { target, iter } => {
            f(target);
            f(iter);
        }
        CompClause::If(c) => f(c),
    };
    match &mut e.kind {
        ExprKind::Int(_) | ExprKind::Float(_) | ExprKind::Str(_) | ExprKind::Bool(_) | ExprKind::None | ExprKind::Name(_) => {}
        ExprKind::FString(ps) => {
            for p in ps {
                match p {
                    FPart::Lit(_) => {}
                    FPart::Expr { expr, .. } => f(expr),
                    FPart::Computed { expr, spec } => {
                        f(expr);
                        f(spec);
                    }
                }
            }
        }
        ExprKind::List(xs) | ExprKind::Tuple(xs) | ExprKind::Set(xs) => xs.iter_mut().for_each(f),
        ExprKind::Dict(kvs) => {
            for (k, v) in kvs {
                k.iter_mut().for_each(&mut *f);
                f(v);
            }
        }
        ExprKind::Star(a) | ExprKind::Walrus { value: a, .. } | ExprKind::Unary(_, a) | ExprKind::Not(a) | ExprKind::Unwrap(a) | ExprKind::Await(a) | ExprKind::AsyncIter(a) => f(a),
        ExprKind::ListComp { elt, clauses } | ExprKind::SetComp { elt, clauses } | ExprKind::GenExp { elt, clauses } => {
            clauses.iter_mut().for_each(|c| clause(c, f));
            f(elt);
        }
        ExprKind::DictComp { key, value, clauses } => {
            clauses.iter_mut().for_each(|c| clause(c, f));
            f(key);
            f(value);
        }
        ExprKind::Binary(_, a, b) | ExprKind::And(a, b) | ExprKind::Or(a, b) | ExprKind::Coalesce(a, b) => {
            f(a);
            f(b);
        }
        ExprKind::Compare(a, rest) => {
            f(a);
            rest.iter_mut().for_each(|r| f(&mut r.1));
        }
        ExprKind::Cond { cond, then, other } => {
            f(cond);
            f(then);
            f(other);
        }
        ExprKind::Call { callee, args } => {
            f(callee);
            args.iter_mut().for_each(|a| f(&mut a.value));
        }
        ExprKind::Attr { obj, .. } => f(obj),
        ExprKind::Index { obj, index } => {
            f(obj);
            f(index);
        }
        ExprKind::Slice { obj, lo, hi, step } => {
            f(obj);
            [lo, hi, step].into_iter().flatten().for_each(|x| f(x));
        }
        ExprKind::Lambda { params, body } => {
            params.iter_mut().filter_map(|p| p.default.as_mut()).for_each(&mut *f);
            if let LambdaBody::Expr(e) = body {
                f(e);
            }
        }
    }
}

/// Calls `f` for the expressions directly inside a statement.
pub fn exprs_mut(s: &mut Stmt, f: &mut dyn FnMut(&mut Expr)) {
    match &mut s.kind {
        StmtKind::Expr(e) | StmtKind::Del(e) => f(e),
        StmtKind::Decl { target, value, .. } => {
            f(target);
            value.iter_mut().for_each(f);
        }
        StmtKind::Assign { targets, value } => {
            targets.iter_mut().for_each(&mut *f);
            f(value);
        }
        StmtKind::AugAssign { target, value, .. } => {
            f(target);
            f(value);
        }
        StmtKind::If { branches, .. } => branches.iter_mut().for_each(|b| f(&mut b.0)),
        StmtKind::While { cond, .. } => f(cond),
        StmtKind::For { target, iter, .. } => {
            f(target);
            f(iter);
        }
        StmtKind::Match { subject, arms } => {
            f(subject);
            for a in arms {
                a.patterns.iter_mut().for_each(|p| pattern_values_mut(p, f));
                a.guard.iter_mut().for_each(&mut *f);
            }
        }
        StmtKind::Return(e) | StmtKind::Yield(e) => e.iter_mut().for_each(f),
        StmtKind::YieldFrom(e) => f(e),
        StmtKind::Raise(e, cause) => e.iter_mut().chain(cause).for_each(f),
        StmtKind::Assert { cond, msg } => {
            f(cond);
            msg.iter_mut().for_each(f);
        }
        _ => {}
    }
}

/// `Config.LIMIT` in `case Config.LIMIT:`
fn pattern_values_mut(p: &mut Pattern, f: &mut dyn FnMut(&mut Expr)) {
    match &mut p.kind {
        PatternKind::Variant { value: Some(e), .. } => f(e),
        PatternKind::Variant { args: Some(ps), .. } | PatternKind::Tuple(ps) | PatternKind::List(ps) | PatternKind::Or(ps) => {
            ps.iter_mut().for_each(|p| pattern_values_mut(p, f))
        }
        PatternKind::Field(_, p) | PatternKind::As(p, _) => pattern_values_mut(p, f),
        PatternKind::Dict(ps) => ps.iter_mut().for_each(|p| pattern_values_mut(&mut p.1, f)),
        _ => {}
    }
}

/// Calls `f` for the blocks of a statement, not those of functions and classes.
pub fn blocks_mut(s: &mut Stmt, f: &mut dyn FnMut(&mut Block)) {
    match &mut s.kind {
        StmtKind::If { branches, orelse } => {
            branches.iter_mut().for_each(|b| f(&mut b.1));
            orelse.iter_mut().for_each(f);
        }
        StmtKind::While { body, orelse, .. } | StmtKind::For { body, orelse, .. } => {
            f(body);
            orelse.iter_mut().for_each(f);
        }
        StmtKind::Match { arms, .. } => arms.iter_mut().for_each(|a| f(&mut a.body)),
        StmtKind::Try { body, handlers, orelse, finally } => {
            f(body);
            handlers.iter_mut().for_each(|h| f(&mut h.body));
            orelse.iter_mut().chain(finally).for_each(f);
        }
        _ => {}
    }
}

/// A class with `__gt__`, `__le__` or `__ge__` but without `__lt__` can be sorted too.
pub fn order(block: &mut Block) {
    for s in block {
        if let StmtKind::Class(c) = &mut s.kind {
            let find = |n: &str| c.methods.iter().find(|m| &*m.name.name == n && m.params.len() == 2).cloned();
            if find("__lt__").is_none() {
                let used = [("__gt__", CmpOp::Gt), ("__le__", CmpOp::Le), ("__ge__", CmpOp::Ge)].into_iter().find_map(|(n, op)| Some((find(n)?, op)));
                if let Some((m, op)) = used {
                    let at = m.name.span;
                    let of = |i: usize| name(&m.params[i].name.name, at);
                    let test = |a: Expr, op: CmpOp, b: Expr| Expr { kind: ExprKind::Compare(Box::new(a), vec![(op, b)]), span: at };
                    let not = |e: Expr| Expr { kind: ExprKind::Not(Box::new(e)), span: at };
                    let less = match op {
                        CmpOp::Gt => test(of(1), op, of(0)),
                        CmpOp::Le => not(test(of(1), op, of(0))),
                        _ => not(test(of(0), op, of(1))),
                    };
                    let mut lt = method("__lt__", m.params.clone(), Some("bool"), vec![stmt(StmtKind::Return(Some(less)), at)], at);
                    if m.params[1].ty.is_none() {
                        Rc::make_mut(&mut lt).params[1].ty = Some(named_type(&c.name.name, at)).filter(|_| c.generics.is_empty());
                    }
                    Rc::make_mut(c).methods.push(lt);
                }
            }
        }
        blocks_mut(s, &mut order);
    }
}

/// Rewrites every expression of a block, outer ones first, functions inside it included.
pub fn rewrite(block: &mut Block, f: &mut dyn FnMut(&mut Expr)) {
    for s in block {
        if let StmtKind::Func(d) = &mut s.kind {
            rewrite(&mut Rc::make_mut(d).body, f);
        }
        exprs_mut(s, &mut |e| rewrite_expr(e, f));
        blocks_mut(s, &mut |b| rewrite(b, f));
    }
}

/// Like [`rewrite`], with the methods of classes.
pub fn rewrite_all(block: &mut Block, f: &mut dyn FnMut(&mut Expr)) {
    each_block(block, &mut |b| {
        for s in b {
            exprs_mut(s, &mut |e| rewrite_expr(e, f));
        }
    });
}

/// Every block of a module: those of its functions, methods and statements, outer ones first.
pub fn each_block(block: &mut Block, f: &mut dyn FnMut(&mut Block)) {
    f(block);
    for s in block {
        match &mut s.kind {
            StmtKind::Func(d) => each_block(&mut Rc::make_mut(d).body, f),
            StmtKind::Class(c) => Rc::make_mut(c).methods.iter_mut().for_each(|m| each_block(&mut Rc::make_mut(m).body, f)),
            StmtKind::Enum(c) => Rc::make_mut(c).methods.iter_mut().for_each(|m| each_block(&mut Rc::make_mut(m).body, f)),
            StmtKind::Extend(c) => Rc::make_mut(c).methods.iter_mut().for_each(|m| each_block(&mut Rc::make_mut(m).body, f)),
            _ => blocks_mut(s, &mut |b| each_block(b, f)),
        }
    }
}

fn functions_of(b: &Block) -> HashMap<Name, Rc<FuncDef>> {
    let own = b.iter().filter_map(|s| if let StmtKind::Func(f) = &s.kind { Some((f.name.name.clone(), f.clone())) } else { None });
    own.collect()
}

pub fn rewrite_expr(e: &mut Expr, f: &mut dyn FnMut(&mut Expr)) {
    f(e);
    if let ExprKind::Lambda { body: LambdaBody::Block(b), .. } = &mut e.kind {
        rewrite(Rc::make_mut(b), f);
    }
    parts_mut(e, &mut |x| rewrite_expr(x, f));
}

/// `__rmul__ = __mul__` in a class body: the same method under another name.
fn method_aliases(c: &mut Rc<ClassDef>) {
    let named = |c: &ClassDef, f: &FieldDef| match f.default.as_ref().map(|d| &d.kind) {
        Some(ExprKind::Name(n)) if f.ty.is_none() => c.methods.iter().find(|m| m.name.name == *n && m.name.span.lo < f.name.span.lo).cloned(),
        _ => None,
    };
    if !c.fields.iter().any(|f| named(c, f).is_some()) {
        return;
    }
    let c = Rc::make_mut(c);
    for f in std::mem::take(&mut c.fields) {
        match named(c, &f) {
            Some(m) => c.methods.push(Rc::new(FuncDef { name: f.name, ..(*m).clone() })),
            None => c.fields.push(f),
        }
    }
}

/// Names of a class body are known in the rest of it: `SIZE = LIMIT * 2` and `def f(self, n=LIMIT)`
/// become `Dog.LIMIT`. `__slots__` says nothing new here.
pub fn class_bodies(b: &mut Block) {
    for s in b {
        let StmtKind::Class(c) = &mut s.kind else { continue };
        if c.fields.iter().any(|f| &*f.name.name == "__slots__") {
            Rc::make_mut(c).fields.retain(|f| &*f.name.name != "__slots__");
        }
        method_aliases(c);
        // `width = width + 1` still means the `width` of the module, so a name counts from the end of its value on.
        let mut known: Vec<(Name, u32)> = c.fields.iter().filter_map(|f| Some((f.name.name.clone(), f.default.as_ref()?.span.hi))).collect();
        known.extend(c.consts.iter().map(|c| (c.0.name.clone(), c.2.span.hi)));
        let mentions = |e: &Expr| {
            let mut found = false;
            rewrite_expr(&mut e.clone(), &mut |e| found |= matches!(&e.kind, ExprKind::Name(n) if known.iter().any(|k| k.0 == *n)));
            found
        };
        let values = c.fields.iter().filter_map(|f| f.default.as_ref()).chain(c.consts.iter().map(|c| &c.2));
        let defaults = c.methods.iter().flat_map(|m| m.params.iter().filter_map(|p| p.default.as_ref()));
        if known.is_empty() || !values.chain(defaults).any(mentions) {
            continue;
        }
        let c = Rc::make_mut(c);
        let class = c.name.clone();
        let mut fix = |e: &mut Expr| {
            rewrite_expr(e, &mut |e| {
                let ExprKind::Name(n) = &e.kind else { return };
                if known.iter().any(|k| k.0 == *n && k.1 <= e.span.lo) {
                    e.kind = ExprKind::Attr {
                        obj: Box::new(name(&class.name, e.span)),
                        name: Ident { name: n.clone(), span: e.span },
                        optional: false,
                    };
                }
            })
        };
        c.fields.iter_mut().filter_map(|f| f.default.as_mut()).for_each(&mut fix);
        c.consts.iter_mut().for_each(|c| fix(&mut c.2));
        for m in &mut c.methods {
            if m.params.iter().any(|p| p.default.is_some()) {
                Rc::make_mut(m).params.iter_mut().filter_map(|p| p.default.as_mut()).for_each(&mut fix);
            }
        }
    }
}

/// `object.__setattr__(self, "low", 1)`, which sets a field of a frozen object, becomes
/// `object(self).low = 1`; the checker knows this form. With a name that only the running program knows it becomes
/// `__own_put(self, name, 1)`.
pub fn set_attributes(b: &mut Block) {
    for s in b {
        blocks_mut(s, &mut |b| set_attributes(b));
        match &mut s.kind {
            StmtKind::Func(f) => set_attributes(&mut Rc::make_mut(f).body),
            StmtKind::Class(c) => Rc::make_mut(c).methods.iter_mut().for_each(|m| set_attributes(&mut Rc::make_mut(m).body)),
            StmtKind::Expr(Expr { kind: ExprKind::Call { callee, args }, span }) => {
                let ExprKind::Attr { obj, name: method, .. } = &callee.kind else { continue };
                let on = match (&obj.kind, &args[..]) {
                    _ if &*method.name != "__setattr__" => continue,
                    (ExprKind::Name(o), [x, _, _]) if &**o == "object" => x.value.clone(),
                    (ExprKind::Call { callee, args }, [_, _]) if args.is_empty() && matches!(&callee.kind, ExprKind::Name(n) if &**n == "super") => {
                        name("self", obj.span)
                    }
                    _ => continue,
                };
                let [.., key, value] = &args[..] else { continue };
                let ExprKind::Str(key_text) = &key.value.kind else {
                    let put = call(name(crate::open_attrs::PUT, *span), vec![on, key.value.clone(), value.value.clone()], *span);
                    s.kind = StmtKind::Expr(put);
                    continue;
                };
                let obj = Box::new(call(name("object", obj.span), vec![on], obj.span));
                let field = Ident { name: Name::new(key_text), span: key.value.span };
                let target = Expr { kind: ExprKind::Attr { obj, name: field, optional: false }, span: *span };
                s.kind = StmtKind::Assign { targets: vec![target], value: value.value.clone() };
            }
            // `self.__dict__[name] = value` in `__setattr__`; elsewhere `open_attrs.rs` has changed it already.
            StmtKind::Assign { targets, value } => {
                let [Expr { kind: ExprKind::Index { obj, index }, span }] = &targets[..] else { continue };
                let ExprKind::Attr { obj: on, name: dict, .. } = &obj.kind else { continue };
                let own = &*dict.name == "__dict__" && matches!(&on.kind, ExprKind::Name(n) if &**n == "self");
                if own && !matches!(index.kind, ExprKind::Str(_)) {
                    let args = vec![(**on).clone(), (**index).clone(), value.clone()];
                    s.kind = StmtKind::Expr(call(name(crate::open_attrs::PUT, *span), args, *span));
                }
            }
            _ => {}
        }
    }
}

/// `sys.stdout = out` becomes `sys._set_stdout(out)`. Tells whether there was one.
pub fn replaced_stdout(b: &mut Block) -> bool {
    let mut any = false;
    for s in b {
        blocks_mut(s, &mut |b| any |= replaced_stdout(b));
        let span = s.span;
        match &mut s.kind {
            StmtKind::Func(f) => any |= replaced_stdout(&mut Rc::make_mut(f).body),
            StmtKind::Class(c) => Rc::make_mut(c).methods.iter_mut().for_each(|m| any |= replaced_stdout(&mut Rc::make_mut(m).body)),
            StmtKind::Assign { targets, value } => {
                let [Expr { kind: ExprKind::Attr { obj, name: field, .. }, .. }] = &targets[..] else { continue };
                if &*field.name != "stdout" || !matches!(&obj.kind, ExprKind::Name(n) if &**n == "sys") {
                    continue;
                }
                let set = attr("sys", &ident("_set_stdout", field.span), field.span);
                s.kind = StmtKind::Expr(call(set, vec![value.clone()], span));
                any = true;
            }
            _ => {}
        }
    }
    any
}

/// What the `return` statements of a function give.
fn results<'b>(b: &'b Block, out: &mut Vec<Option<&'b Expr>>) {
    for s in b {
        if let StmtKind::Return(e) = &s.kind {
            out.push(e.as_ref());
        }
        scan::child_blocks(s).for_each(|b| results(b, out));
    }
}

// ------------------------------------------------------- finding decorators

/// The variables that a lambda or a comprehension makes
fn own_names(e: &Expr) -> Option<HashSet<Name>> {
    match &e.kind {
        ExprKind::Lambda { params, .. } => Some(params.iter().map(|p| p.name.name.clone()).collect()),
        ExprKind::ListComp { clauses, .. } | ExprKind::SetComp { clauses, .. } | ExprKind::GenExp { clauses, .. } | ExprKind::DictComp { clauses, .. } => {
            let mut out = vec![];
            for c in clauses {
                if let CompClause::For { target, .. } = c {
                    scan::target_names(target, &mut out);
                }
            }
            Some(out.into_iter().map(|(n, _)| n).collect())
        }
        _ => None,
    }
}

impl Pass<'_> {
    fn error(&mut self, span: Span, en: impl Into<String>, id: impl Into<String>, help: (&str, &str)) {
        let d = Diag::error(span, en, id).help(help.0, help.1);
        // Every copy of a decorator has the same mistakes.
        if !self.diags.iter().any(|x| x.span == span && x.msg.en == d.msg.en) {
            self.diags.push(d);
        }
    }

    fn block(&mut self, b: &mut Block, top: bool) {
        if !top {
            self.scopes.push(functions_of(b));
        }
        for mut s in std::mem::take(b) {
            // Blocks of `x => { ... }`.
            exprs_mut(&mut s, &mut |e| self.expr(e));
            blocks_mut(&mut s, &mut |b| self.block(b, false));
            let span = s.span;
            match s.kind {
                StmtKind::Func(f) => {
                    let place = if top { Place::Module } else { Place::Nested };
                    self.func(Rc::unwrap_or_clone(f), place, span, b);
                }
                StmtKind::Class(c) => {
                    let mut c = Rc::unwrap_or_clone(c);
                    self.several_bases(&mut c);
                    if let Some(k) = self.python_enum(&c) {
                        let more = c.base.as_ref().and_then(|b| self.enum_bases.get(base_name(b)?)).map(|b| b.1.clone()).unwrap_or_default();
                        if c.fields.iter().all(|f| f.default.is_none()) {
                            let own: HashSet<Name> = c.methods.iter().map(|m| m.name.name.clone()).collect();
                            let all = c.methods.iter().cloned().chain(more.iter().filter(|m| !own.contains(&m.name.name)).cloned()).collect();
                            self.enum_bases.insert(c.name.name.clone(), (k, all));
                        }
                        let mut one = vec![stmt(crate::enums::convert(c, k, more, self.diags), span)];
                        self.enum_methods(&mut one);
                        b.append(&mut one);
                        continue;
                    }
                    if self.python_base(&c) == Some("NamedTuple") {
                        named_tuple(&mut c);
                    }
                    if c.methods.iter().any(|m| &*m.name.name == "__init__") {
                        self.with_init.insert(c.name.name.clone());
                    }
                    let after = self.class_decorators(&mut c);
                    self.cached_properties(&mut c);
                    let generics = c.generics.iter().map(|g| named_type(&g.name, g.span)).collect();
                    let ty = TypeExprKind::Name { path: vec![c.name.clone()], args: generics };
                    let ty = Some(TypeExpr { kind: ty, span: c.name.span });
                    let info = ClassInfo { ty, generics: c.generics.clone(), is_class: !c.is_struct };
                    let mut more = vec![];
                    self.methods(&mut c.methods, &info, &mut more);
                    b.push(stmt(StmtKind::Class(Rc::new(c)), span));
                    b.append(&mut more);
                    b.extend(after);
                }
                StmtKind::Enum(e) => {
                    let mut one = vec![stmt(StmtKind::Enum(e), span)];
                    self.enum_methods(&mut one);
                    b.append(&mut one);
                }
                StmtKind::Extend(e) => {
                    let mut e = Rc::unwrap_or_clone(e);
                    let mut more = vec![];
                    self.methods(&mut e.methods, &ClassInfo { ty: None, generics: vec![], is_class: false }, &mut more);
                    b.push(stmt(StmtKind::Extend(Rc::new(e)), span));
                    b.append(&mut more);
                }
                StmtKind::Assign { targets, value } => match self.cached_copy(&targets, &value) {
                    Some(f) => {
                        let place = if top { Place::Module } else { Place::Nested };
                        // `fib = cache(fib)` decorates the function itself.
                        let same = |s: &Stmt| matches!(&s.kind, StmtKind::Func(g) if g.name.name == f.name.name && g.decorators.is_empty());
                        match b.iter().position(same) {
                            Some(i) => {
                                let mut out = vec![];
                                if let StmtKind::Func(old) = b.remove(i).kind {
                                    self.func(FuncDef { decorators: f.decorators, ..Rc::unwrap_or_clone(old) }, place, span, &mut out);
                                }
                                b.splice(i..i, out);
                            }
                            None => self.func(f, place, span, b),
                        }
                    }
                    None => b.push(stmt(StmtKind::Assign { targets, value }, span)),
                },
                kind => b.push(stmt(kind, span)),
            }
        }
        if !top {
            self.scopes.pop();
            // A local function that was only a decorator has no use any more.
            for n in std::mem::take(&mut self.copied) {
                let at = b.iter().position(|s| matches!(&s.kind, StmtKind::Func(f) if f.name.name == n));
                match at {
                    Some(at) => {
                        let def = b.remove(at);
                        if scan::free_names(&[], b).contains(&n) {
                            b.insert(at, def);
                        }
                    }
                    None => self.copied.push(n),
                }
            }
        }
    }

    fn expr(&mut self, e: &mut Expr) {
        if let ExprKind::Lambda { body: LambdaBody::Block(b), .. } = &mut e.kind {
            self.block(Rc::make_mut(b), false);
        }
        if self.tasks {
            self.task_expr(e);
        }
        self.partial_expr(e);
        let own = own_names(e);
        let inner = own.is_some();
        self.locals.extend(own);
        if let ExprKind::Call { callee, .. } = &mut e.kind {
            // `replace(x, a=1)` from `dataclasses` needs the fields of the type.
            let std = self.library_name(callee);
            match std.as_deref() {
                Some("replace") => callee.kind = ExprKind::Name("__replace".into()),
                Some("asdict") => callee.kind = ExprKind::Name("__asdict".into()),
                Some("astuple") => callee.kind = ExprKind::Name("__astuple".into()),
                Some("fields") => callee.kind = ExprKind::Name("__fields".into()),
                Some("is_dataclass") => callee.kind = ExprKind::Name("__is_dataclass".into()),
                _ => {}
            }
        }
        parts_mut(e, &mut |x| self.expr(x));
        if inner {
            self.locals.pop();
        }
    }

    /// The name in Python's library of `field`, `dataclasses.field`.
    fn library_name(&self, e: &Expr) -> Option<Name> {
        match &e.kind {
            ExprKind::Name(n) => match self.own.get(n) {
                Some(What::Std(real)) => Some(real.clone()),
                _ => None,
            },
            ExprKind::Attr { obj, name, .. } if matches!(&obj.kind, ExprKind::Name(n) if matches!(&**n, "dataclasses" | "collections")) => {
                Some(name.name.clone())
            }
            _ => None,
        }
    }

    fn methods(&mut self, methods: &mut Vec<Rc<FuncDef>>, info: &ClassInfo, more: &mut Block) {
        for m in std::mem::take(methods) {
            let span = m.span;
            let mut out = vec![];
            let mut m = Rc::unwrap_or_clone(m);
            if matches!(&*m.name.name, "__exit__" | "__aexit__") {
                exit_method(&mut m);
            }
            self.func(m, Place::Method(info), span, &mut out);
            for s in out {
                match s.kind {
                    // The last one is the method, the others stand behind the class.
                    StmtKind::Func(f) if !f.name.name.contains('.') => methods.push(f),
                    _ => more.push(s),
                }
            }
        }
        for m in methods.iter() {
            if let Some(d) = m.decorators.iter().find(|d| d.path() == "setter") {
                let n = &m.name.name;
                let getter = methods.iter().any(|g| g.name.name == *n && g.decorators.iter().any(|d| d.path() == "property"));
                if !getter {
                    self.error(
                        d.span,
                        format!("`{n}` has a setter, but there is no `@property` of that name"),
                        format!("`{n}` punya setter, tetapi tidak ada `@property` dengan nama itu"),
                        ("write `@property` and a method that returns the value first", "tulis dulu `@property` dan metode yang mengembalikan nilainya"),
                    );
                }
            }
        }
    }

    /// `@cached_property`: the value is kept in a list, which is empty at first.
    ///
    /// ```text
    ///     x.cache = []
    ///     @property
    ///     def x(self):
    ///         if not self.x.cache: self.x.cache.append(self.x.raw())
    ///         return self.x.cache[0]
    /// ```
    fn cached_properties(&mut self, c: &mut ClassDef) {
        let mut raws = vec![];
        for m in &mut c.methods {
            let [d] = &m.decorators[..] else { continue };
            let selfish = m.params.len() == 1 && &*m.params[0].name.name == "self";
            if !selfish || !matches!(self.target(d), Target::Known(k) if &*k == "cached_property") {
                continue;
            }
            let at = m.name.span;
            let mut raw = m.clone();
            let f = Rc::make_mut(&mut raw);
            f.decorators.clear();
            // One name per class: the method of a base class must not call the one of a subclass.
            f.name = ident(format!("{}@{}{}", f.name.name, c.name.name, at.lo), at);
            let store = ident(format!("{}@cache{}", m.name.name, at.lo), at);
            let list = |items| Expr { kind: ExprKind::List(items), span: at };
            c.fields.push(FieldDef { name: store.clone(), ty: None, default: Some(list(vec![])) });
            let kept = || attr("self", &store, at);
            let empty = Expr { kind: ExprKind::Not(Box::new(kept())), span: at };
            let add = Expr { kind: ExprKind::Attr { obj: Box::new(kept()), name: ident("append", at), optional: false }, span: at };
            let fill = stmt(StmtKind::Expr(call(add, vec![call(attr("self", &f.name, at), vec![], at)], at)), at);
            let first = ExprKind::Index { obj: Box::new(kept()), index: Box::new(Expr { kind: ExprKind::Int(0), span: at }) };
            let m = Rc::make_mut(m);
            m.decorators[0].expr = name("property", m.decorators[0].span);
            m.body = vec![
                stmt(StmtKind::If { branches: vec![(empty, vec![fill])], orelse: None }, at),
                stmt(StmtKind::Return(Some(Expr { kind: first, span: at })), at),
            ].into();
            raws.push(raw);
        }
        c.methods.append(&mut raws);
    }

    fn target(&self, d: &Decorator) -> Target {
        let path = d.path();
        let (first, rest) = path.split_once('.').unwrap_or((&path, ""));
        let known = |n: &str| match n {
            "statis" => Some(Name::from("static")),
            _ => KNOWN.contains(&n).then(|| n.into()),
        };
        let std = |n: &str| match known(n) {
            Some(k) => Target::Known(k),
            None if n == "singledispatch" => Target::Unknown,
            None => Target::Value(false),
        };
        if first.is_empty() {
            return Target::Value(false);
        }
        if rest.is_empty() {
            for (i, s) in self.scopes.iter().enumerate().skip(1).rev() {
                if let Some(f) = s.get(first) {
                    return Target::Func(f.clone(), None, i > 0);
                }
            }
        }
        match self.own.get(first) {
            Some(What::Func) if rest.is_empty() => match self.scopes[0].get(first) {
                Some(f) => Target::Func(f.clone(), None, false),
                None => Target::Value(false),
            },
            Some(What::Class) if rest.is_empty() => Target::Value(true),
            Some(What::From(m, n)) if rest.is_empty() => self.in_module(*m, n),
            Some(What::Module(m)) => self.in_module(*m, rest),
            Some(What::Std(n)) => std(n),
            Some(What::StdModule) => std(rest),
            Some(_) => Target::Value(false),
            None => {
                let library = matches!(first, "functools" | "abc" | "contextlib" | "dataclasses" | "typing");
                match known(if library && !rest.is_empty() { rest } else { &path }) {
                    Some(n) => Target::Known(n),
                    None => Target::Unknown,
                }
            }
        }
    }

    fn in_module(&self, m: ModId, n: &str) -> Target {
        for s in &self.mods[m.0 as usize].ast.body {
            match &s.kind {
                StmtKind::Func(f) if &*f.name.name == n => return Target::Func(f.clone(), Some(m), false),
                StmtKind::Class(c) if &*c.name.name == n => return Target::Value(true),
                _ => {}
            }
        }
        Target::Value(false)
    }

    // -------------------------------------------------------- functions

    /// Adds the function to `out`, with what its decorators make of it.
    fn func(&mut self, mut f: FuncDef, place: Place, span: Span, out: &mut Block) {
        self.scopes.push(functions_of(&f.body));
        self.locals.push(f.params.iter().map(|p| p.name.name.clone()).chain(scan::plain_locals(&f.body, &[], false).into_keys()).collect());
        self.partial_defs(&f.params, &mut f.body, false);
        self.scopes.pop();
        self.inside.push(f.name.span);
        let slots = self.slots.len();
        self.block(&mut f.body, false);
        self.empty_slots(&mut f.body, slots);
        self.inside.pop();
        self.locals.pop();
        let decorators = std::mem::take(&mut f.decorators);
        // Marks above and below the first decorator that is a function of the program.
        let mut outer = vec![];
        let mut inner = vec![];
        let mut calls: Vec<(Decorator, Target)> = vec![];
        let others = decorators.len() > 1;
        for d in decorators {
            // `update_wrapper(f, g)` gives the lambda another name.
            if crate::named_lambdas::is_mark(&d) {
                outer.extend(Some(d).filter(|_| !others));
                continue;
            }
            let is_setter = matches!(place, Place::Method(_)) && d.path() == format!("{}.setter", f.name.name);
            let target = if is_setter { Target::Known("setter".into()) } else { self.target(&d) };
            let known = match target {
                Target::Known(k) => k,
                Target::Unknown => {
                    self.unknown(&d, &place);
                    continue;
                }
                Target::Func(def, ..) if self.is_endless(&def, d.span) => return,
                t => {
                    calls.push(self.with_call(d, t));
                    continue;
                }
            };
            if let (Place::Nested, true, [Arg { value: of @ Expr { kind: ExprKind::Name(_), .. }, .. }]) = (&place, &*known == "wraps", d.args()) {
                outer.push(Decorator { expr: call(name("called", d.span), vec![of.clone()], d.span), span: d.span });
                continue;
            }
            if let Some(mark) = self.known(&f, &d, &known, &place) {
                let mut mark = Decorator { expr: name(mark, d.span), span: d.span };
                if let Some(limit) = cache_limit(&d, &known) {
                    mark.expr = call(mark.expr, vec![limit], d.span);
                }
                if calls.is_empty() { outer.push(mark) } else { inner.push(mark) }
            }
        }
        let has = |ds: &[Decorator], m: &str| ds.iter().any(|d| d.path() == m);
        if has(&outer, "abstract") && is_stub(&f.body) {
            let error = call(name("NotImplementedError", f.name.span), vec![], f.name.span);
            f.body = vec![stmt(StmtKind::Raise(Some(error), None), f.name.span)].into();
        }
        if let Some(at) = outer.iter().position(|d| matches!(&*d.path(), "contextmanager" | "asynccontextmanager")) {
            outer.remove(at);
            context_manager(&mut f);
        }
        if calls.is_empty() {
            if has(&outer, "cache") {
                return self.cached(f, outer, place, span, out);
            }
            f.decorators = outer;
            out.push(stmt(StmtKind::Func(Rc::new(f)), span));
            return;
        }
        if let Some(d) = inner.iter().find(|d| d.path() != "cache") {
            self.error(
                d.span,
                format!("`@{}` must stand above the other decorators", d.path()),
                format!("`@{}` harus berada di atas dekorator lainnya", d.path()),
                ("the lowest decorator is applied first", "dekorator paling bawah diterapkan lebih dulu"),
            );
        }
        self.wrap(f, calls, outer, inner, place, span, out);
    }

    /// `@debug` is `@debug()` for a decorator with optional arguments, see `two_ways.rs`.
    fn with_call(&self, d: Decorator, target: Target) -> (Decorator, Target) {
        let Target::Func(def, module, local) = &target else { return (d, target) };
        match (two_ways::with_call(&d), two_ways::with_options(def)) {
            (Some(d), Some(own)) => (d, Target::Func(Rc::new(own), *module, *local)),
            _ => (d, target),
        }
    }

    /// The decorator gives its argument back, so that it is enough to call it.
    fn direct_call(&mut self, d: Decorator, target: Target, given: Expr, out: &mut Block) -> Stmt {
        let span = d.span;
        let deco = self.own_call(d, target, None, out);
        stmt(StmtKind::Expr(call(deco, vec![given], span)), span)
    }

    /// The expression behind the `@`. `@debug(prefix="> ")` calls the version of `debug` that only takes the options.
    /// `of`: the function of the module that gets the decorator.
    fn own_call(&mut self, mut d: Decorator, target: Target, of: Option<&Name>, out: &mut Block) -> Expr {
        if let Target::Func(def, module, local) = target {
            // `wrapper.calls = 0`: every decorated function has such a variable of its own.
            if let (Some(f), false) = (of, local) {
                let mut copy = self.copy_of(&def);
                let kept = crate::func_attrs::of_decorated(&mut copy, f, &mut self.attrs);
                if !kept.is_empty() {
                    copy.decorators.clear();
                    self.inside.push(def.name.span);
                    self.block(&mut copy.body, false);
                    self.inside.pop();
                    let own = name(&copy.name.name, d.span);
                    match &mut d.expr.kind {
                        ExprKind::Call { callee, .. } => **callee = own,
                        _ => d.expr = own,
                    }
                    self.place(copy, module, local, d.span, kept, out);
                    return d.expr;
                }
            }
            if matches!(self.target(&d), Target::Func(own, ..) if !Rc::ptr_eq(&own, &def)) {
                let copy = self.copy_of(&def);
                if let ExprKind::Call { callee, .. } = &mut d.expr.kind {
                    **callee = name(&copy.name.name, d.span);
                }
                self.place(copy, module, local, d.span, vec![], out);
            }
        }
        d.expr
    }

    /// The function under a name of its own
    fn copy_of(&mut self, def: &FuncDef) -> FuncDef {
        self.count += 1;
        let mut copy = def.clone();
        copy.name = ident(format!("{}.{}", def.name.name, self.count), def.name.span);
        (copy.export, copy.doc) = (false, None);
        copy
    }

    /// Adds a copy of a decorator to the module of the decorator. `kept`: other names to import from there.
    fn place(&mut self, copy: FuncDef, module: Option<ModId>, local: bool, at: Span, kept: Vec<Name>, out: &mut Block) {
        let (copy_name, span) = (copy.name.name.clone(), copy.span);
        let copy = stmt(StmtKind::Func(Rc::new(copy)), span);
        match module {
            None if local => out.push(copy),
            None => self.extra.push(copy),
            Some(m) => {
                let to = &mut self.mods[m.0 as usize];
                if let Some(facts) = &mut to.facts {
                    facts.add(std::slice::from_ref(&copy));
                }
                to.ast.body.push(copy);
                // The import of the copy; nothing else in this file has the place of the decorator.
                let at = Span { hi: at.lo, ..at };
                let import = Import::From { path: vec![ident("decorator", at)], names: std::iter::once(copy_name).chain(kept).map(|n| (ident(n, at), None)).collect() };
                self.imports.insert(at, m);
                self.extra.push(stmt(StmtKind::Import(import), at));
            }
        }
    }

    fn unknown(&mut self, d: &Decorator, place: &Place) {
        let path = d.path();
        let last = path.rsplit('.').next().unwrap_or(&path);
        let help = match last {
            "setter" => ("the method of a setter has the name of the property: `@size.setter` stands above `def size(self, value):`", "metode setter bernama sama dengan propertinya: `@size.setter` berada di atas `def size(self, value):`"),
            "getter" | "deleter" => ("a property has only a method that reads it and a `@name.setter`", "properti hanya punya metode yang membacanya dan `@nama.setter`"),
            "singledispatch" => ("it works for functions at the top of a file", "ini berlaku untuk fungsi di tingkat teratas sebuah berkas"),
            _ => ("a decorator is a function that takes a function and returns one", "dekorator adalah fungsi yang menerima fungsi dan mengembalikan fungsi"),
        };
        let mut diag = Diag::error(d.span, format!("unknown decorator `@{path}`"), format!("dekorator `@{path}` tidak dikenal"));
        let names = KNOWN.iter().copied().chain(self.scopes.iter().flat_map(|s| s.keys().map(|k| &**k)));
        match scan::best_match(&path, names) {
            Some(b) if matches!(place, Place::Method(_)) || !matches!(&*b, "static" | "property") => {
                diag = diag.help(format!("did you mean `@{b}`?"), format!("maksud Anda `@{b}`?"));
            }
            _ => diag = diag.help(help.0, help.1),
        }
        self.diags.push(diag);
    }

    /// The mark for a decorator of the library, if it has a meaning here.
    fn known(&mut self, f: &FuncDef, d: &Decorator, known: &str, place: &Place) -> Option<&'static str> {
        let method = match place {
            Place::Method(info) => Some(*info),
            _ => None,
        };
        let n = &f.name.name;
        if method.is_none() && matches!(known, "static" | "staticmethod" | "classmethod" | "property" | "cached_property" | "abstractmethod") {
            self.error(
                d.span,
                format!("`@{}` belongs in front of a method", d.path()),
                format!("`@{}` hanya untuk metode", d.path()),
                ("only functions inside a class are methods", "hanya fungsi di dalam kelas yang merupakan metode"),
            );
            return None;
        }
        if matches!(known, "dataclass" | "total_ordering") {
            self.error(
                d.span,
                format!("`@{}` belongs in front of a class", d.path()),
                format!("`@{}` hanya untuk kelas", d.path()),
                ("move it above the line with `class`", "pindahkan ke atas baris `class` (`kelas`)"),
            );
            return None;
        }
        let args = d.args();
        let counted = known == "lru_cache" || known == "wraps";
        if matches!(d.expr.kind, ExprKind::Call { .. }) && !counted {
            self.error(
                d.span,
                format!("`@{}` takes no arguments", d.path()),
                format!("`@{}` tidak menerima argumen", d.path()),
                ("write only its name", "tulis namanya saja"),
            );
            return None;
        }
        let takes = f.params.len();
        match known {
            "static" | "staticmethod" => Some("static"),
            "property" | "cached_property" | "setter" => {
                let want = if known == "setter" { 2 } else { 1 };
                let selfish = f.params.first().is_some_and(|p| &*p.name.name == "self");
                if takes != want || !selfish || f.params.iter().any(|p| p.star || p.default.is_some()) {
                    let (en, id) = if want == 1 { ("only `self`", "hanya `self`") } else { ("`self` and the new value", "`self` dan nilai baru") };
                    let help = if want == 1 { ("a property is read without parentheses", "properti dibaca tanpa tanda kurung") } else { ("for example `def size(self, value):`", "misalnya `def size(self, value):`") };
                    self.error(f.name.span, format!("`{n}` must take {en}"), format!("`{n}` harus menerima {id}"), help);
                    return None;
                }
                Some(if want == 1 { "property" } else { "setter" })
            }
            "abstractmethod" => {
                if method.is_some_and(|m| m.is_class) {
                    return Some("abstract");
                }
                self.error(
                    d.span,
                    "only methods of a class can be abstract",
                    "hanya metode kelas yang bisa abstrak",
                    ("structs and enums cannot be inherited from", "struct dan enum tidak bisa diwarisi"),
                );
                None
            }
            "cache" | "lru_cache" => {
                if let Some(a) = args.iter().find(|a| a.name.as_ref().is_some_and(|n| !matches!(&*n.name, "maxsize" | "typed"))) {
                    self.error(
                        a.value.span,
                        "`@lru_cache` takes only `maxsize` and `typed`",
                        "`@lru_cache` hanya menerima `maxsize` dan `typed`",
                        ("write `@cache` or `@lru_cache(maxsize=none)`", "tulis `@cache` atau `@lru_cache(maxsize=kosong)`"),
                    );
                }
                if f.params.iter().any(|p| p.star) {
                    self.error(
                        d.span,
                        format!("`{n}` cannot be cached: `*` parameters are a list, which cannot be a key"),
                        format!("`{n}` tidak bisa disimpan hasilnya: parameter `*` berupa list, yang tidak bisa menjadi kunci"),
                        ("give it a fixed number of parameters", "beri jumlah parameter yang tetap"),
                    );
                    return None;
                }
                Some("cache")
            }
            "contextmanager" | "asynccontextmanager" => {
                let waits = known == "asynccontextmanager";
                if waits != f.is_async {
                    let (right, def) = if f.is_async { ("asynccontextmanager", "async def") } else { ("contextmanager", "def") };
                    self.error(
                        d.span,
                        format!("`@{known}` cannot be used with `{def}`"),
                        format!("`@{known}` tidak bisa dipakai dengan `{def}`"),
                        (&format!("write `@{right}`"), &format!("tulis `@{right}`")),
                    );
                    return None;
                }
                if scan::yields(&f.body) {
                    return Some(if waits { "asynccontextmanager" } else { "contextmanager" });
                }
                self.error(
                    f.name.span,
                    format!("`{n}` must contain a `yield`"),
                    format!("`{n}` harus berisi `yield` (`hasilkan`)"),
                    ("the block of `with` runs where the function stops at `yield`", "blok `dengan` berjalan di tempat fungsi berhenti pada `hasilkan`"),
                );
                None
            }
            // `@override`, `@final`, `@wraps(f)`, ...
            _ => None,
        }
    }

    /// `fast = cache(slow)`, `fast = lru_cache(maxsize=None)(slow)`: a function `fast` with `@cache` that calls `slow`.
    fn cached_copy(&self, targets: &[Expr], value: &Expr) -> Option<FuncDef> {
        let ([Expr { kind: ExprKind::Name(new), span }], ExprKind::Call { callee, args }) = (targets, &value.kind) else { return None };
        let [Arg { name: None, value: Expr { kind: ExprKind::Name(old), .. } }] = &args[..] else { return None };
        let d = Decorator { expr: (**callee).clone(), span: callee.span };
        if !matches!(self.target(&d), Target::Known(k) if &*k == "cache" || &*k == "lru_cache") {
            return None;
        }
        let def = self.scopes.iter().rev().find_map(|s| s.get(old))?;
        let mut f = (**def).clone();
        let names: Vec<Expr> = f.params.iter().map(|p| name(&p.name.name, *span)).collect();
        let run = call(name(old, *span), names, *span);
        f.body = vec![stmt(if no_result(def) { StmtKind::Expr(run) } else { StmtKind::Return(Some(run)) }, *span)].into();
        (f.name, f.decorators, f.export) = (ident(new.clone(), *span), vec![d], false);
        Some(f)
    }

    /// `@cache`: the function looks its arguments up in a dict and calls `f.raw` for new ones.
    ///
    /// ```text
    /// def fib(n):
    ///     var fib.key = n
    ///     if not (fib.key in fib.cache): fib.cache[fib.key] = fib.raw(n)
    ///     return fib.cache[fib.key]
    /// ```
    ///
    /// The checker gives every instance of the function its own `fib.cache` (`Marks::cache`).
    /// A function inside another one has it as a variable: it may use other variables around it,
    /// so the results are valid only during one call of the outer function.
    fn cached(&mut self, mut f: FuncDef, marks: Vec<Decorator>, place: Place, span: Span, out: &mut Block) {
        let at = f.name.span;
        let n = f.name.name.clone();
        let nested = matches!(place, Place::Nested);
        let store = format!("{n}.cache");
        let mut raw = f.clone();
        raw.decorators.clear();
        raw.export = false;
        for p in &mut raw.params {
            // `f.__wrapped__(1)` may leave out what has a plain value; anything else is made once, by `f`.
            use ExprKind::{Bool, Float, Int, None as Nothing, Str};
            p.default = p.default.take().filter(|d| matches!(d.kind, Bool(_) | Float(_) | Int(_) | Nothing | Str(_)));
            p.named = false;
        }
        // A default needs one in every parameter behind it.
        let first = raw.params.iter().rposition(|p| p.default.is_none()).unwrap_or(0);
        raw.params[..first].iter_mut().for_each(|p| p.default = None);
        let assign = |target: Expr, value: Expr| stmt(StmtKind::Assign { targets: vec![target], value }, at);
        let names: Vec<Expr> = f.params.iter().map(|p| name(&p.name.name, p.name.span)).collect();
        let run = match place {
            Place::Method(info) => {
                // One name per class: the method of a base class must not call the one of a subclass.
                let class = match info.ty.as_ref().map(|t| &t.kind) {
                    Some(TypeExprKind::Name { path, .. }) => path[0].name.clone(),
                    _ => "".into(),
                };
                raw.name = ident(format!("{n}@{class}{}", at.lo), at);
                let is_static = marks.iter().any(|d| d.path() == "static");
                raw.decorators = marks.iter().filter(|d| d.path() == "static").cloned().collect();
                let (owner, skip) = match &f.cls {
                    Some(c) => (c.name.clone(), 0),
                    None if is_static => (class, 0),
                    None => ("self".into(), 1),
                };
                call(attr(&owner, &raw.name, at), names[skip.min(names.len())..].to_vec(), at)
            }
            _ => {
                raw.name = ident(format!("{n}.raw"), at);
                call(name(&raw.name.name, at), names.clone(), at)
            }
        };
        let key = match names.len() {
            1 => names[0].clone(),
            0 => Expr { kind: ExprKind::Bool(true), span: at },
            _ => Expr { kind: ExprKind::Tuple(names), span: at },
        };
        let result = !no_result(&f);
        let key_name = format!("{n}.key");
        let slot = || Expr { kind: ExprKind::Index { obj: Box::new(name(&store, at)), index: Box::new(name(&key_name, at)) }, span: at };
        let new = Expr { kind: ExprKind::Compare(Box::new(name(&key_name, at)), vec![(CmpOp::NotIn, name(&store, at))]), span: at };
        let compute = match result {
            true => vec![assign(slot(), run)],
            false => vec![stmt(StmtKind::Expr(run), at), assign(slot(), Expr { kind: ExprKind::Bool(true), span: at })],
        };
        let raw = stmt(StmtKind::Func(Rc::new(raw)), span);
        let target = name(&key_name, at);
        f.body = vec![stmt(StmtKind::Decl { kind: DeclKind::Var, target, ty: None, value: Some(key) }, at)].into();
        if nested {
            out.push(assign(name(&store, at), Expr { kind: ExprKind::Dict(vec![]), span: at }));
            // Inside, because two closures cannot call each other.
            f.body.push(raw);
        } else {
            out.push(raw);
        }
        f.body.push(stmt(StmtKind::If { branches: vec![(new, compute)], orelse: None }, at));
        if result {
            f.body.push(stmt(StmtKind::Return(Some(slot())), at));
        }
        let limit = marks.iter().find(|d| d.path() == "cache").and_then(|d| d.args().first().map(|a| a.value.clone()));
        f.decorators = marks.into_iter().filter(|d| !nested || d.path() != "cache").collect();
        for d in f.decorators.iter_mut().filter(|d| d.path() == "cache") {
            d.expr = name("cache", d.span);
        }
        if let Some(limit) = limit {
            if nested {
                // `fib.cache = {}`
                out.pop();
            }
            out.extend(counted::counted(&mut f, limit, nested));
        }
        out.push(stmt(StmtKind::Func(Rc::new(f)), span));
    }
}

/// `maxsize` of `@lru_cache`, unless it is none: then the results are kept in a plain dict.
fn cache_limit(d: &Decorator, known: &str) -> Option<Expr> {
    if known != "lru_cache" {
        return None;
    }
    let given = d.args().iter().find(|a| a.name.as_ref().is_none_or(|n| &*n.name == "maxsize"));
    let limit = given.map_or(Expr { kind: ExprKind::Int(128), span: d.span }, |a| a.value.clone());
    (!matches!(limit.kind, ExprKind::None)).then_some(limit)
}

// --------------------------------------------- decorators of the program

/// Types of the parameters and of the result of a decorated function, for the copy of a decorator.
struct Signature {
    params: Vec<TypeExpr>,
    ret: Option<TypeExpr>,
    /// `func.__name__`
    name: Name,
}

/// What the function that a decorator returns looks like.
struct Wrapper {
    /// It has a result.
    result: bool,
    /// Its parameters, when there are more or fewer than those of the decorated function.
    params: Option<Vec<Param>>,
}

/// `deco(value)`
struct Applied {
    value: Expr,
    result: bool,
    object: bool,
    params: Option<Vec<Param>>,
}

impl Signature {
    fn ty(&self, span: Span) -> TypeExpr {
        let ret = self.ret.clone().map(Box::new);
        TypeExpr { kind: TypeExprKind::Func { params: self.params.clone(), ret }, span }
    }
}

impl Pass<'_> {
    /// Applies decorators that are functions of the program.
    #[allow(clippy::too_many_arguments)]
    fn wrap(&mut self, f: FuncDef, calls: Vec<(Decorator, Target)>, outer: Vec<Decorator>, inner: Vec<Decorator>, place: Place, span: Span, out: &mut Block) {
        let at = f.name.span;
        let n = f.name.name.clone();
        let deco = calls[0].0.path();
        let method = match place {
            Place::Method(info) => Some(info),
            _ => None,
        };
        let has_self = method.is_some() && f.params.first().is_some_and(|p| &*p.name.name == "self") && !outer.iter().any(|d| d.path() == "static");
        let keeps = !matches!(place, Place::Method(_)) && calls.iter().all(|(d, t)| self.gives_back(t, d));
        let as_given = {
            let fixed = method.is_some_and(|m| !outer.is_empty() || m.ty.is_none() || !m.generics.is_empty());
            self.as_given(&f, &calls, method.filter(|_| has_self), fixed)
        };
        let mut fail = |en: String, id: String, span: Span, help: (&str, &str)| {
            self.diags.push(Diag::error(span, en, id).help(help.0, help.1));
        };
        if let Some(info) = method {
            let raised = &*n == "__init__" || f.cls.is_some() || info.ty.is_none() || !info.generics.is_empty();
            if raised || block_calls(&f.body, "super") {
                fail(
                    format!("`@{deco}` cannot be used for this method"),
                    format!("`@{deco}` tidak bisa dipakai untuk metode ini"),
                    calls[0].0.span,
                    (
                        "only methods of a class without type parameters can have it, not `__init__`, class methods or methods that use `super()`",
                        "hanya metode kelas tanpa parameter tipe yang bisa memakainya, bukan `__init__`, metode kelas, atau metode yang memakai `super()`",
                    ),
                );
                return;
            }
        }
        let untyped = f.params.iter().enumerate().find(|(i, p)| {
            let open = p.star && matches!(&p.ty, Some(TypeExpr { kind: TypeExprKind::Name { args, .. }, .. }) if args.is_empty());
            (p.ty.is_none() || open) && !(*i == 0 && has_self)
        });
        // `@register("sum", kind="math")` that only keeps the function: a call behind the function does the same.
        if keeps {
            let mut own = f;
            own.decorators = outer.into_iter().chain(inner).collect();
            let several = calls.len() > 1;
            let mut decos = vec![];
            for (d, t) in calls {
                let at = d.span;
                let mut deco = self.own_call(d, t, None, out);
                // `@tag("a")` above `@tag("b")`: `tag("a")` runs first, and what it gives back gets the function last.
                if several && matches!(deco.kind, ExprKind::Call { .. }) {
                    self.count += 1;
                    let kept = name(&format!("{n}{MARK}{}", self.count), Span { hi: at.lo, ..at });
                    out.push(stmt(StmtKind::Assign { targets: vec![kept.clone()], value: deco }, at));
                    deco = kept;
                }
                decos.push((at, deco));
            }
            out.push(stmt(StmtKind::Func(Rc::new(own)), span));
            for (at, deco) in decos.into_iter().rev() {
                out.push(stmt(StmtKind::Expr(call(deco, vec![name(&n, at)], at)), at));
            }
            return;
        }
        // Without types the first call decides them, as for a lambda in a variable.
        let local = calls.iter().any(|(_, t)| matches!(t, Target::Func(_, _, true)));
        let any_count = as_given || f.params.iter().any(|p| p.star || p.rest);
        let open = untyped.is_some() && !local && !any_count && inner.is_empty();
        if method.is_none() && (any_count || untyped.is_some() && !open) {
            let top = matches!(place, Place::Module);
            return self.replaced(f, calls, top, outer.into_iter().chain(inner).collect(), span, out);
        }
        if let (true, true, Some(info)) = (any_count, outer.is_empty(), method) {
            return self.replaced_method(f, calls, as_given, info, inner, span, out);
        }
        if let Some((_, p)) = untyped.filter(|_| !open) {
            let p = &p.name.name;
            fail(
                format!("`{n}` needs a type for `{p}`, because it is passed to the decorator `@{deco}`"),
                format!("`{n}` memerlukan tipe untuk `{p}`, karena diberikan ke dekorator `@{deco}`"),
                at,
                ("for example `def f(n: int):`", "misalnya `def f(n: int):`"),
            );
            return;
        }
        let nested = matches!(place, Place::Nested);
        let base = match method.and_then(|m| m.ty.as_ref()).map(|t| &t.kind) {
            Some(TypeExprKind::Name { path, .. }) => format!("{}.{n}", path[0].name),
            _ => n.to_string(),
        };
        // `@cache` above the others has its own `f.raw`.
        let cached = outer.iter().any(|d| d.path() == "cache");
        let base = if cached { format!("{base}.inner") } else { base };
        // The function itself, under another name and without what only calls by name need.
        let mut raw = f.clone();
        raw.name = ident(format!("{base}.raw"), at);
        raw.export = false;
        raw.decorators = inner;
        for (i, p) in raw.params.iter_mut().enumerate() {
            (p.star, p.named) = (false, false);
            if !open {
                p.default = None;
            }
            if i == 0 && has_self {
                p.ty = method.and_then(|m| m.ty.clone());
            }
        }
        let mut names: Vec<Name> = raw.params.iter().map(|p| p.name.name.clone()).collect();
        let unknown = |at: Span| named_type("__Any", at);
        let mut types: Vec<TypeExpr> = raw.params.iter().map(|p| p.ty.clone().unwrap_or_else(|| unknown(at))).collect();
        let shell: Vec<Param> = raw.params.iter().cloned().map(|p| Param { default: None, ..p }).collect();
        let args = |names: &[Name], s: Span| names.iter().map(|n| name(n, s)).collect::<Vec<_>>();
        let raw_name = raw.name.name.clone();
        let mut silent = no_result(&f);
        let mut defs = vec![];
        let mut value = name(&raw_name, at);
        if silent {
            // `result = func(*args)` works for a function without a result: it gives none.
            let none = TypeExpr { kind: TypeExprKind::Optional(Box::new(named_type("__Nothing", at))), span: at };
            let mut run = raw.clone();
            run.name = ident(format!("{base}.none"), at);
            run.decorators = vec![];
            run.ret = Some(none);
            run.body = vec![
                stmt(StmtKind::Expr(call(name(&raw_name, at), args(&names, at), at)), at),
                stmt(StmtKind::Return(Some(Expr { kind: ExprKind::None, span: at })), at),
            ].into();
            value = name(&run.name.name, at);
            defs.push(run);
        }
        if open {
            let run = call(value, args(&names, at), at);
            value = Expr { kind: ExprKind::Lambda { params: shell, body: LambdaBody::Expr(Box::new(run)) }, span: at };
        }
        if raw.decorators.is_empty() {
            out.push(stmt(StmtKind::Func(Rc::new(raw)), span));
        } else {
            let marks = std::mem::take(&mut raw.decorators);
            self.cached(raw, marks, if nested { Place::Nested } else { Place::Module }, span, out);
        }
        out.extend(defs.into_iter().map(|d| stmt(StmtKind::Func(Rc::new(d)), span)));
        let mut result = true;
        let mut object = false;
        let mut shown = n.clone();
        let mut called: Option<String> = None;
        let simple = nested && self.is_simple(&f, &calls);
        let mut changed = None;
        for (d, target) in calls.into_iter().rev() {
            let renamed = match &target {
                Target::Func(def, ..) => wrapper_name(def),
                _ => None,
            };
            let sig = Signature { params: types.clone(), ret: call_type(&f), name: shown.clone() };
            let of = matches!(place, Place::Module).then_some(&n);
            let Some(a) = self.apply(&d, target, value, sig, result, of, out) else { return };
            (value, result, object) = (a.value, a.result, a.object);
            if let Some(ps) = a.params {
                if let Some(p) = ps.iter().find(|p| p.ty.is_none()) {
                    let (deco, p, count, own) = (d.path(), &p.name.name, ps.len(), types.len());
                    self.error(
                        d.span,
                        format!("the function that `@{deco}` returns does not have the same parameters as `{n}` ({count} instead of {own}), so `{p}` needs a type"),
                        format!("parameter fungsi yang dikembalikan `@{deco}` tidak sama dengan `{n}` ({count}, bukan {own}), jadi `{p}` memerlukan tipe"),
                        ("write it in the decorator, for example `def wrapper(x: int):`", "tulis di dekoratornya, misalnya `def wrapper(x: int):`"),
                    );
                    return;
                }
                names = ps.iter().map(|p| p.name.name.clone()).collect();
                types = ps.iter().filter_map(|p| p.ty.clone()).collect();
                changed = Some(ps);
            }
            if let Some(long) = renamed {
                shown = long.rsplit('.').next().unwrap_or(&long).into();
                called = Some(long);
            }
        }
        silent |= !result;
        if object && method.is_none() {
            // An object with `__call__`: `f.count` should work, so the name is the object itself.
            out.push(stmt(StmtKind::Assign { targets: vec![name(&n, at)], value }, at));
            return;
        }
        let decorated = if nested { self.slot_of(&n) } else { format!("{base}.decorated") };
        let target = name(&decorated, at);
        // Recursive calls need the type before the decorator has run.
        let ty = (!nested && !open && method.is_none() && self.is_recursive(&n))
            .then(|| TypeExpr { kind: TypeExprKind::Func { params: types, ret: call_type(&f).map(Box::new) }, span: at });
        out.push(match nested {
            true => stmt(StmtKind::Assign { targets: vec![target], value }, at),
            false => stmt(StmtKind::Decl { kind: DeclKind::Const, target, ty, value: Some(value) }, at),
        });
        let mut front = f;
        if let Some(mut ps) = changed {
            if has_self && !ps.is_empty() {
                ps.splice(..1, front.params.drain(..1));
                names[0] = "self".into();
            }
            front.params = ps;
        }
        let run = call(name(&decorated, at), args(&names, at), at);
        front.body = vec![stmt(if silent { StmtKind::Expr(run) } else { StmtKind::Return(Some(run)) }, at)].into();
        front.ret = None;
        front.is_async = false;
        if cached {
            return self.cached(front, outer, place, span, out);
        }
        front.decorators = outer;
        if let Some(long) = called {
            front.decorators.push(called_mark(long, at));
        }
        let front = stmt(StmtKind::Func(Rc::new(front)), span);
        if nested {
            self.front_first((&n, names.len()), front, at, simple, out);
        } else {
            out.push(front);
        }
    }

    /// `def total(self, *xs)` with decorators: a method that calls what they make of a function with `self` and `*xs`.
    #[allow(clippy::too_many_arguments)]
    fn replaced_method(&mut self, f: FuncDef, calls: Vec<(Decorator, Target)>, as_given: bool, class: &ClassInfo, marks: Vec<Decorator>, span: Span, out: &mut Block) {
        let at = f.name.span;
        let of = match class.ty.as_ref().map(|t| &t.kind) {
            Some(TypeExprKind::Name { path, .. }) => format!("{}.{}", path[0].name, f.name.name),
            _ => f.name.name.to_string(),
        };
        let mut raw = f.clone();
        raw.params[0].ty = class.ty.clone();
        let long = Expr { kind: ExprKind::Str(of.as_str().into()), span: at };
        raw.decorators = marks.into_iter().chain([Decorator { expr: call(name("called", at), vec![long], at), span: at }]).collect();
        let decorated = ident(format!("{of}.decorated"), at);
        let value = self.applied(raw, format!("{of}{MARK}raw"), calls, None, span, out);
        out.push(stmt(StmtKind::Decl { kind: DeclKind::Const, target: name(&decorated.name, at), ty: None, value: Some(value) }, at));
        let mut front = f;
        if as_given {
            // The wrapper gets the arguments as the call gives them.
            front.params.truncate(1);
            front.params.extend(any_params(true, at));
        }
        let run = crate::callables::passed(name(&decorated.name, at), &front);
        front.body = vec![stmt(if no_result(&front) { StmtKind::Expr(run) } else { StmtKind::Return(Some(run)) }, at)].into();
        (front.ret, front.is_async) = (None, false);
        out.push(stmt(StmtKind::Func(Rc::new(front)), span));
    }

    /// `f = deco(f)` behind the function, for `*args` and where nothing but the calls tells the types.
    fn replaced(&mut self, f: FuncDef, calls: Vec<(Decorator, Target)>, top: bool, marks: Vec<Decorator>, span: Span, out: &mut Block) {
        // The variable has a place of its own.
        let place = Span { hi: f.name.span.lo, ..calls[0].0.span };
        let shown = f.name.name.clone();
        // What the highest decorator makes of it has the name of its wrapper, if nothing changes that.
        let long = calls.iter().find_map(|c| if let Target::Func(def, ..) = &c.1 { wrapper_name(def) } else { None });
        let simple = self.is_simple(&f, &calls);
        let value = self.applied(FuncDef { decorators: marks, ..f }, format!("{shown}{MARK}raw"), calls, top.then_some(&shown), span, out);
        let Some(i) = recursion::first_user(out, &shown).filter(|_| !top) else {
            out.push(stmt(StmtKind::Assign { targets: vec![name(&shown, place)], value }, place));
            return;
        };
        self.slot_first((i, &shown), value, long, place, simple, out);
    }

    /// Adds the function under another name. The result: what its decorators make of it. `of`: see `own_call`.
    fn applied(&mut self, mut raw: FuncDef, new: String, calls: Vec<(Decorator, Target)>, of: Option<&Name>, span: Span, out: &mut Block) -> Expr {
        let at = raw.name.span;
        raw.name = ident(new, at);
        raw.export = false;
        let mut value = name(&raw.name.name, at);
        out.push(stmt(StmtKind::Func(Rc::new(raw)), span));
        for (d, target) in calls.into_iter().rev() {
            // Every call has a place of its own.
            let span = Span { hi: at.hi, ..d.span };
            let deco = self.own_call(d, target, of, out);
            value = call(deco, vec![value], span);
        }
        value
    }

    /// The function of this module can call itself, directly or through others.
    fn is_recursive(&self, f: &Name) -> bool {
        let mut todo = vec![f.clone()];
        let mut seen: HashSet<Name> = HashSet::default();
        while let Some(n) = todo.pop() {
            let Some(def) = self.scopes[0].get(&n) else { continue };
            for m in scan::free_names(&def.params, &def.body) {
                if m == *f {
                    return true;
                }
                if seen.insert(m.clone()) {
                    todo.push(m);
                }
            }
        }
        false
    }

    /// Reports a decorator that its own body uses: applying it once would apply it again and again.
    fn is_endless(&mut self, deco: &FuncDef, at: Span) -> bool {
        if !self.inside.contains(&deco.name.span) {
            return false;
        }
        let n = &deco.name.name;
        let (en, id) = if deco.span.file == at.file && deco.span.lo <= at.lo && at.hi <= deco.span.hi {
            (format!("`{n}` decorates a function in its own body"), format!("`{n}` menghias fungsi di dalam tubuhnya sendiri"))
        } else {
            (format!("`{n}` decorates a function in a decorator that `{n}` uses itself"), format!("`{n}` menghias fungsi di dalam dekorator yang dipakai `{n}` sendiri"))
        };
        self.error(
            at,
            en,
            id,
            (
                "this would call the decorator again and again; if the function below should stand behind the decorator, indent both less",
                "dekorator ini akan dipanggil tanpa henti; kalau fungsi di bawahnya seharusnya berada setelah dekorator, kurangi indentasi keduanya",
            ),
        );
        true
    }

    /// `real`: signature of the decorated function; `result`: calling `value` gives something; `of`: its name, if it is a
    /// function of the module.
    #[allow(clippy::too_many_arguments)]
    fn apply(&mut self, d: &Decorator, target: Target, value: Expr, real: Signature, result: bool, of: Option<&Name>, out: &mut Block) -> Option<Applied> {
        let at = d.span;
        let args = match &d.expr.kind {
            ExprKind::Call { args, .. } => Some(args.clone()),
            _ => None,
        };
        let (def, module, local) = match target {
            Target::Func(def, module, local) => (def, module, local),
            t => {
                let object = matches!(t, Target::Value(true)) && args.is_none();
                return Some(Applied { value: call(d.expr.clone(), vec![value], at), result, object, params: None });
            }
        };
        let mut copy = self.copy_of(&def);
        copy.decorators.clear();
        self.inside.push(def.name.span);
        self.block(&mut copy.body, false);
        self.inside.pop();
        let kept = of.map_or(vec![], |f| crate::func_attrs::of_decorated(&mut copy, f, &mut self.attrs));
        let mut letters: Vec<Ident> = (0..real.params.len()).map(|i| ident(format!("T.{i}"), at)).collect();
        letters.extend(result.then(|| ident("T.result", at)));
        let n = real.params.len();
        let sig = if local {
            // A closure cannot have type parameters.
            if result && real.ret.is_none() {
                let f = &real.name;
                self.error(
                    d.span,
                    format!("`{f}` needs a result type, because `@{}` is a local function", d.path()),
                    format!("`{f}` memerlukan tipe hasil, karena `@{}` adalah fungsi lokal", d.path()),
                    ("for example `def f(n: int) -> int:`", "misalnya `def f(n: int) -> int:`"),
                );
                return None;
            }
            letters.clear();
            self.copied.push(def.name.name.clone());
            Signature { ret: if result { real.ret } else { None }, ..real }
        } else {
            let mut types: Vec<TypeExpr> = letters.iter().map(|l| named_type(&l.name, at)).collect();
            let ret = types.drain(n..).next();
            Signature { params: types, ret, name: real.name }
        };
        let copy_name = copy.name.name.clone();
        let mut wrapper = None;
        let run = match args {
            None => {
                wrapper = specialise(&mut copy, &sig);
                call(name(&copy_name, at), vec![value], at)
            }
            Some(mut args) => {
                // `def repeat(n): def deco(f): ...; return deco` becomes `def repeat(n, *, f)`.
                let func = ident("f.0", at);
                let mut found = false;
                for s in returned(&mut copy.body) {
                    if s.params.len() == 1 && !s.params[0].star && is_decorator(s, &def.params) {
                        found = true;
                        wrapper = specialise(s, &sig).or(wrapper);
                    }
                }
                if !found {
                    let n = &def.name.name;
                    self.error(
                        d.span,
                        format!("`{n}` does not return a decorator, so it is written without arguments here"),
                        format!("`{n}` tidak mengembalikan dekorator, jadi di sini ditulis tanpa argumen"),
                        (
                            "with arguments it is a function that returns the decorator, which takes the function",
                            "dengan argumen, ia adalah fungsi yang mengembalikan dekorator, dan dekorator itu menerima fungsinya",
                        ),
                    );
                    return None;
                }
                // `@outer(1)` above `@inner(2)`: `outer(1)` runs before everything that belongs to `inner`.
                let later = matches!(value.kind, ExprKind::Call { .. });
                hand_over(&mut copy.body, &func.name, later);
                let ty = sig.ty(at);
                let ty = if later { TypeExpr { kind: TypeExprKind::Func { params: vec![], ret: Some(Box::new(ty)) }, span: at } } else { ty };
                // `**options` stays the last one.
                let end = copy.params.iter().position(|p| p.rest).unwrap_or(copy.params.len());
                copy.params.insert(end, Param { named: true, ..param(func.name.clone(), Some(ty), at) });
                copy.ret = None;
                let value = match later {
                    true => Expr { kind: ExprKind::Lambda { params: vec![], body: LambdaBody::Expr(Box::new(value)) }, span: at },
                    false => value,
                };
                args.push(Arg { name: Some(func), value });
                let callee = Box::new(name(&copy_name, at));
                Expr { kind: ExprKind::Call { callee, args }, span: at }
            }
        };
        copy.generics.extend(letters);
        returned(&mut copy.body).filter(|s| returned_keep(&s.body)).for_each(keep_types);
        if returned_keep(&copy.body) {
            keep_types(&mut copy);
        }
        self.place(copy, module, local, at, kept, out);
        let (result, params) = wrapper.map_or((result, None), |w| (w.result, w.params));
        Some(Applied { value: run, result, object: false, params })
    }
}

/// `def deco(f): ...` returns a function, or `f` itself. `outer`: parameters of the function
/// around it; what calls one of them is what a decorator returns.
fn is_decorator(f: &FuncDef, outer: &[Param]) -> bool {
    let is_outer = |e: &Expr| matches!(&e.kind, ExprKind::Name(n) if outer.iter().any(|p| p.name.name == *n));
    returns_function(&f.body)
        || f.body.iter().any(|s| match &s.kind {
            StmtKind::Return(Some(e)) => match &e.kind {
                ExprKind::Name(n) => *n == f.params[0].name.name,
                ExprKind::Lambda { .. } => true,
                ExprKind::Call { callee, .. } => !is_outer(callee),
                _ => false,
            },
            _ => false,
        })
}

/// `__qualname__` of what a decorator returns, unless it is still the one of the decorated function.
fn wrapper_name(deco: &FuncDef) -> Option<String> {
    let b = &deco.body;
    let defs = || b.iter().filter_map(|s| if let StmtKind::Func(f) = &s.kind { Some(f) } else { None });
    if defs().any(|f| f.decorators.iter().any(|d| d.path().ends_with("wraps"))) {
        return None;
    }
    let name = b.iter().find_map(|s| match &s.kind {
        StmtKind::Return(Some(Expr { kind: ExprKind::Name(n), .. })) => Some(n),
        _ => None,
    })?;
    let def = defs().find(|f| f.name.name == *name)?;
    // `def deco(f): ...; return f`: the function keeps its name.
    let same = |e: &Expr| matches!(&e.kind, ExprKind::Name(n) if def.params.first().is_some_and(|p| p.name.name == *n));
    if def.body.iter().any(|s| matches!(&s.kind, StmtKind::Return(Some(e)) if same(e))) {
        return None;
    }
    // `return deco` of a decorator with arguments: what matters is what `deco` returns.
    let inner = match def.params.len() == 1 && !def.params[0].star && returns_function(&def.body) {
        true => wrapper_name(def)?,
        false => name.to_string(),
    };
    if two_ways::is_inner(def) {
        return Some(inner.trim_start_matches('.').to_string());
    }
    Some(format!("{}.<locals>.{inner}", deco.name.name))
}

fn returns_function(b: &Block) -> bool {
    b.iter().any(|s| match &s.kind {
        StmtKind::Return(Some(Expr { kind: ExprKind::Name(n), .. })) => {
            b.iter().any(|s| matches!(&s.kind, StmtKind::Func(f) if f.name.name == *n))
        }
        _ => false,
    })
}

/// It returns a function inside it whose parameters have no types, as decorators do.
pub fn returns_open(b: &Block) -> bool {
    let open = |n: &Name| {
        b.iter().any(|s| match &s.kind {
            StmtKind::Func(f) => f.name.name == *n && f.params.iter().any(|p| p.ty.as_ref().is_none_or(open_type)),
            _ => false,
        })
    };
    b.iter().any(|s| matches!(&s.kind, StmtKind::Return(Some(Expr { kind: ExprKind::Name(n), .. })) if open(n)))
}

/// The block returns a function with the mark of `keep_types`.
fn returned_keep(b: &Block) -> bool {
    b.iter().any(|s| matches!(&s.kind, StmtKind::Func(f) if crate::decls::has_mark(f, crate::decls::KEEPS_TYPES)))
}

/// Functions of a block that it returns by name.
fn returned(b: &mut Block) -> impl Iterator<Item = &mut FuncDef> {
    let mut names = HashSet::default();
    fn collect(b: &Block, out: &mut HashSet<Name>) {
        for s in b {
            if let StmtKind::Return(Some(Expr { kind: ExprKind::Name(n), .. })) = &s.kind {
                out.insert(n.clone());
            }
            scan::child_blocks(s).for_each(|b| collect(b, out));
        }
    }
    collect(b, &mut names);
    b.iter_mut().filter_map(move |s| match &mut s.kind {
        StmtKind::Func(f) if names.contains(&f.name.name) => Some(Rc::make_mut(f)),
        _ => None,
    })
}

/// `return deco` becomes `return deco(f)`. `later`: `f` is a function that makes the decorated function.
fn hand_over(b: &mut Block, f: &str, later: bool) {
    for s in b {
        if let StmtKind::Return(Some(e)) = &mut s.kind {
            let span = e.span;
            let callee = std::mem::replace(e, name(f, span));
            let value = if later { call(name(f, span), vec![], span) } else { name(f, span) };
            *e = call(callee, vec![value], span);
        }
        blocks_mut(s, &mut |b| hand_over(b, f, later));
    }
}

/// Gives the parameters of a decorator and of the functions it returns the types of the decorated
/// function. Returns what the function it returns is like, unless it is the decorated one.
fn specialise(deco: &mut FuncDef, sig: &Signature) -> Option<Wrapper> {
    let func = deco.params.first_mut()?;
    let func_name = func.name.name.clone();
    let given = match &func.ty {
        // Types that are written out count.
        Some(TypeExpr { kind: TypeExprKind::Func { params, ret }, .. }) if params.len() == sig.params.len() => {
            Some(Signature { params: params.clone(), ret: ret.as_ref().map(|r| (**r).clone()), name: sig.name.clone() })
        }
        Some(t) if !open_type(t) => None,
        _ => {
            func.ty = Some(sig.ty(func.name.span));
            None
        }
    };
    let sig = given.as_ref().unwrap_or(sig);
    if deco.ret.as_ref().is_some_and(open_type) {
        deco.ret = None;
    }
    rewrite(&mut deco.body, &mut |e| {
        let ExprKind::Attr { obj, name, .. } = &e.kind else { return };
        if matches!(&*name.name, "__name__" | "__qualname__") && matches!(&obj.kind, ExprKind::Name(n) if *n == func_name) {
            e.kind = ExprKind::Str(sig.name.into());
        }
    });
    let mut result = None;
    for s in &mut deco.body {
        // `return lambda x: ...`
        let StmtKind::Return(Some(Expr { kind: ExprKind::Lambda { params, body }, .. })) = &mut s.kind else { continue };
        let args = fit(params, sig);
        result = Some(Wrapper { result: true, params: other_count(params, sig) });
        match body {
            LambdaBody::Expr(e) => {
                if let Some((args, names)) = args {
                    rewrite_expr(e, &mut |e| single_args(e, &args, &names));
                }
            }
            LambdaBody::Block(b) => {
                result = Some(Wrapper { result: scan::returns_value(b), params: other_count(params, sig) });
                if let Some((args, names)) = args {
                    rewrite(Rc::make_mut(b), &mut |e| single_args(e, &args, &names));
                }
            }
        }
    }
    for w in returned(&mut deco.body) {
        if w.ret.as_ref().is_some_and(open_type) {
            w.ret = None;
        }
        let has_result = !no_result(w);
        // Nobody can pass `def wrapper(*args, times=3)` a value for `times`.
        let at = w.params.iter().position(|p| p.star).map_or(w.params.len(), |i| i + 1);
        let named: Vec<Param> = w.params.drain(at..).collect();
        if let Some((args, names)) = fit(&mut w.params, sig) {
            rewrite(&mut w.body, &mut |e| single_args(e, &args, &names));
        }
        let fixed = named.into_iter().filter_map(|p| {
            let span = p.name.span;
            Some(stmt(StmtKind::Assign { targets: vec![name(&p.name.name, span)], value: p.default? }, span))
        });
        let fixed: Block = fixed.collect();
        w.body.splice(0..0, fixed);
        if w.params.iter().all(|p| p.ty.as_ref().is_some_and(|t| !is_any(t)) && !p.star && !p.rest) {
            keep_types(w);
        }
        result = Some(Wrapper { result: has_result, params: other_count(&w.params, sig) });
    }
    result
}

/// What follows after [`MARK`] in the names of this file
pub const ENDS: [&str; 3] = ["raw", recursion::SLOT, recursion::EARLY];

/// The mark of a function that has the name `n` when the program runs
fn called_mark(n: String, at: Span) -> Decorator {
    Decorator { expr: call(name("called", at), vec![Expr { kind: ExprKind::Str(n.into()), span: at }], at), span: at }
}

/// `*args, **options`. `names`: with the second one
fn any_params(names: bool, at: Span) -> Vec<Param> {
    let mut all = vec![Param { star: true, ..param("args", None, at) }];
    if names {
        // Every parameter has a place of its own, and so has the dict.
        let (before, behind) = (Span { hi: at.lo, ..at }, Span { lo: at.hi, ..at });
        let empty = Expr { kind: ExprKind::Dict(vec![]), span: before };
        all.push(Param { rest: true, named: true, default: Some(empty), ..param("options", Some(named_type("dict", before)), behind) });
    }
    all
}

/// Marks a function in the copy of a decorator whose parameters have the types of the decorated function: as a value it
/// stays a function of this type, also where functions are values of any kind.
fn keep_types(f: &mut FuncDef) {
    let at = f.name.span;
    f.decorators.push(Decorator { expr: name(crate::decls::KEEPS_TYPES, at), span: at });
}

/// `def wrapper(*args, **kwargs)` gets one parameter for each one of the decorated function.
/// Returns the name `args` and the names that take its place.
fn fit(params: &mut Vec<Param>, sig: &Signature) -> Option<(Name, Vec<Name>)> {
    let star = params.iter().position(|p| p.star);
    let plain = star.unwrap_or(params.len());
    if plain > sig.params.len() || (star.is_none() && plain != sig.params.len()) {
        if let (Some(p), Some(t)) = (params.first_mut().filter(|p| &*p.name.name == "self"), sig.params.first()) {
            p.ty = Some(t.clone());
        }
        return None;
    }
    for (p, t) in params.iter_mut().zip(&sig.params) {
        if !p.star && p.ty.as_ref().is_none_or(open_type) {
            p.ty = Some(t.clone());
        }
    }
    let args = params.drain(star?..).next()?.name;
    let first = params.len();
    for (i, t) in sig.params[first..].iter().enumerate() {
        params.push(param(format!("{}.{i}", args.name), Some(t.clone()), args.span));
    }
    Some((args.name, params[first..].iter().map(|p| p.name.name.clone()).collect()))
}

/// The parameters, if there are not as many as in the decorated function.
fn other_count(params: &[Param], sig: &Signature) -> Option<Vec<Param>> {
    (params.len() != sig.params.len()).then(|| params.iter().map(|p| Param { default: None, ..p.clone() }).collect())
}

/// `f(*args)` becomes `f(args.0, args.1)`, any other `args` the tuple of all of them.
fn single_args(e: &mut Expr, args: &str, names: &[Name]) {
    let is_args = |x: &Expr| matches!(&x.kind, ExprKind::Star(a) if matches!(&a.kind, ExprKind::Name(n) if &**n == args));
    let each = |x: Expr| -> Vec<Expr> {
        if is_args(&x) { names.iter().map(|n| name(n, x.span)).collect() } else { vec![x] }
    };
    match &mut e.kind {
        ExprKind::Call { args: xs, .. } if xs.iter().any(|a| is_args(&a.value)) => {
            *xs = std::mem::take(xs)
                .into_iter()
                .flat_map(|a| {
                    let name = a.name;
                    each(a.value).into_iter().map(move |value| Arg { name: name.clone(), value })
                })
                .collect();
        }
        ExprKind::List(xs) | ExprKind::Tuple(xs) | ExprKind::Set(xs) if xs.iter().any(is_args) => {
            *xs = std::mem::take(xs).into_iter().flat_map(each).collect();
        }
        ExprKind::Name(n) if &**n == args => {
            let xs = names.iter().map(|n| name(n, e.span)).collect();
            e.kind = ExprKind::Tuple(xs);
        }
        _ => {}
    }
}

// ------------------------------------------------------------ data classes

impl Pass<'_> {
    fn enum_methods(&mut self, one: &mut Block) {
        let mut more = vec![];
        for s in one.iter_mut() {
            let methods = match &mut s.kind {
                StmtKind::Enum(e) => &mut Rc::make_mut(e).methods,
                StmtKind::Class(c) => &mut Rc::make_mut(c).methods,
                _ => continue,
            };
            self.methods(methods, &ClassInfo { ty: None, generics: vec![], is_class: false }, &mut more);
        }
        one.append(&mut more);
    }

    fn python_enum(&self, c: &ClassDef) -> Option<crate::enums::Kind> {
        if let Some(b) = c.base.as_ref().and_then(|b| self.enum_bases.get(base_name(b)?)) {
            return Some(b.0);
        }
        crate::enums::kind(self.python_base(c)?)
    }

    /// An enum and a named tuple have no other base class.
    fn several_bases(&mut self, c: &mut ClassDef) {
        let special = |s: &Self, b: &TypeExpr| {
            let base = s.python_class(b, c.is_struct);
            base == Some("NamedTuple") || base.and_then(crate::enums::kind).is_some() || base_name(b).is_some_and(|n| s.enum_bases.contains_key(n))
        };
        if c.more.is_empty() || !c.bases().any(|b| special(self, b)) {
            return;
        }
        let first = c.bases().position(|b| special(self, b)).unwrap_or(0);
        let other = c.bases().nth(usize::from(first == 0)).map_or(c.span, |b| b.span);
        self.error(
            other,
            "an enum or a NamedTuple cannot have another base class",
            "enum atau NamedTuple tidak bisa punya kelas induk lain",
            ("write the methods in the class itself, or as functions", "tulis metodenya di kelas itu sendiri, atau sebagai fungsi"),
        );
        let special = c.bases().nth(first).cloned();
        c.base = special;
        c.more.clear();
    }

    fn python_base<'c>(&'c self, c: &'c ClassDef) -> Option<&'c str> {
        self.python_class(c.base.as_ref()?, c.is_struct)
    }

    /// `Enum` in `class Color(Enum)`, unless the program has a class of its own with that name.
    fn python_class<'c>(&'c self, b: &'c TypeExpr, is_struct: bool) -> Option<&'c str> {
        let TypeExprKind::Name { path, args } = &b.kind else { return None };
        let last = &path[path.len() - 1].name;
        let known = match self.own.get(&path[0].name) {
            None => path.len() == 1,
            Some(What::Std(n)) if path.len() == 1 => return Some(n),
            Some(What::StdModule) => path.len() == 2,
            Some(_) => false,
        };
        (known && args.is_empty() && !is_struct).then_some(&**last)
    }

    /// The result: calls of functions of the program that get the class and give it back, such as `register(Dog)`.
    fn class_decorators(&mut self, c: &mut ClassDef) -> Block {
        let mut calls = vec![];
        let fields = self.inherited_all(c);
        if let (false, Some(root)) = (fields.is_empty(), self.root(self.data_base(c))) {
            self.data.insert(c.name.name.clone(), fields);
            self.roots.insert(c.name.name.clone(), root);
        }
        for d in std::mem::take(&mut c.decorators) {
            if d.path() == crate::nested::INNER {
                c.decorators.push(d);
                continue;
            }
            let known = match self.target(&d) {
                Target::Known(k) => k,
                Target::Unknown => {
                    self.unknown(&d, &Place::Module);
                    continue;
                }
                t => {
                    let (d, t) = self.with_call(d.clone(), t);
                    if self.gives_back(&t, &d) {
                        // The lowest one is called first.
                        let span = d.span;
                        let run = self.direct_call(d, t, name(&c.name.name, span), &mut calls);
                        calls.insert(0, run);
                        continue;
                    }
                    if matches!(t, Target::Func(..) | Target::Value(true)) && calls.is_empty() {
                        calls.push(crate::replaced_classes::replace(&d, &c.name));
                        self.replaced.push(c.name.name.clone());
                        continue;
                    }
                    "".into()
                }
            };
            match &*known {
                "dataclass" => self.data_class(c, &d),
                // WeaR derives all comparisons from `__lt__` and `__eq__`.
                "total_ordering" | "final" | "runtime_checkable" => {}
                _ => self.error(
                    d.span,
                    format!("`@{}` cannot be used for a class", d.path()),
                    format!("`@{}` tidak bisa dipakai untuk kelas", d.path()),
                    (
                        "in front of a class belong `@dataclass`, `@total_ordering` and functions of the program that return the class itself",
                        "di depan kelas bisa ada `@dataclass`, `@total_ordering`, dan fungsi program yang mengembalikan kelas itu sendiri",
                    ),
                ),
            }
        }
        calls
    }

    /// `@register` or `@registry.add("dog")` in front of a class: the function returns the class that it gets.
    fn gives_back(&self, target: &Target, d: &Decorator) -> bool {
        let path = d.path();
        let method = path.rsplit_once('.').map(|(_, n)| n);
        let (f, skip) = match (target, method) {
            (Target::Func(f, ..), _) => (f.clone(), 0),
            (Target::Value(false), Some(n)) => {
                let mut found = self.classes.values().flat_map(|c| c.methods.iter().filter(|m| &*m.name.name == n));
                let (Some(m), None) = (found.next(), found.next()) else { return false };
                let of_class = m.decorators.iter().any(|d| matches!(&*d.path(), "static" | "staticmethod" | "statis"));
                (m.clone(), usize::from(!of_class))
            }
            _ => return false,
        };
        let mut skip = skip;
        let mut inner = f;
        if matches!(d.expr.kind, ExprKind::Call { .. }) {
            let mut out = vec![];
            results(&inner.body, &mut out);
            let [Some(Expr { kind: ExprKind::Name(n), .. })] = out[..] else { return false };
            let Some(f) = functions_of(&inner.body).get(n).cloned() else { return false };
            (inner, skip) = (f, 0);
        }
        let Some(p) = inner.params.get(skip) else { return false };
        let mut out = vec![];
        results(&inner.body, &mut out);
        // `for d in ds: f = d(f)`
        if scan::plain_locals(&inner.body, &[], false).contains_key(&p.name.name) {
            return false;
        }
        !out.is_empty() && out.iter().all(|e| matches!(e, Some(Expr { kind: ExprKind::Name(n), .. }) if *n == p.name.name))
    }

    /// The fields of all base classes, in the order of Python: those of the last one first.
    fn inherited_all(&self, c: &ClassDef) -> Vec<DataField> {
        let mut all: Vec<DataField> = vec![];
        for b in c.bases().collect::<Vec<_>>().into_iter().rev() {
            for f in self.inherited(Some(b)) {
                match all.iter_mut().find(|g| g.name.name == f.name.name) {
                    Some(g) => *g = f,
                    None => all.push(f),
                }
            }
        }
        all
    }

    /// The first base class that is a data class.
    fn data_base<'c>(&self, c: &'c ClassDef) -> Option<&'c TypeExpr> {
        c.bases().find(|b| !self.inherited(Some(b)).is_empty()).or(c.base.as_ref())
    }

    /// Fields a class inherits from its data classes.
    fn inherited(&self, base: Option<&TypeExpr>) -> Vec<DataField> {
        let Some(TypeExpr { kind: TypeExprKind::Name { path, .. }, .. }) = base else { return vec![] };
        let last = &path[path.len() - 1].name;
        if path.len() == 1 {
            if let Some(fs) = self.data.get(last) {
                return fs.clone();
            }
        }
        let (m, n) = match self.own.get(&path[0].name) {
            Some(What::From(m, n)) if path.len() == 1 => (*m, n.clone()),
            Some(What::Module(m)) if path.len() == 2 => (*m, last.clone()),
            _ => return vec![],
        };
        for s in &self.mods[m.0 as usize].ast.body {
            if let StmtKind::Class(c) = &s.kind {
                // Its own base may be anywhere: only the fields of this class are known.
                if c.name.name == n && c.methods.iter().any(|m| &*m.name.name == "__repr__") {
                    let fields = c.fields.iter().filter(|f| f.ty.is_some());
                    let open = |f: &FieldDef| DataField {
                        name: f.name.clone(),
                        ty: None,
                        default: f.default.clone(),
                        repr: true,
                        compare: true,
                        init: true,
                        named: c.methods.iter().any(|m| {
                            &*m.name.name == "__init__" && m.params.iter().any(|p| p.named && p.name.name == f.name.name)
                        }),
                    };
                    return fields.map(open).collect();
                }
            }
        }
        vec![]
    }

    /// Writes the methods a `@dataclass` has.
    fn data_class(&mut self, c: &mut ClassDef, d: &Decorator) {
        let at = c.name.span;
        if c.methods.iter().any(|m| &*m.name.name == "__is_data") {
            let class = &c.name.name;
            return self.error(
                d.span,
                format!("`{class}` is a data class already"),
                format!("`{class}` sudah menjadi dataclass"),
                ("remove this `@dataclass`", "hapus `@dataclass` ini"),
            );
        }
        let mut on: HashMap<&str, bool> = [("eq", true), ("repr", true)].into_iter().collect();
        const FLAGS: &[&str] = &["init", "repr", "eq", "order", "unsafe_hash", "frozen", "match_args", "kw_only", "slots", "weakref_slot"];
        for a in d.args() {
            let n = a.name.as_ref().map_or("", |n| &n.name);
            match (FLAGS.iter().find(|f| **f == n), &a.value.kind) {
                (Some(f), ExprKind::Bool(b)) if *f != "init" || *b => {
                    on.insert(f, *b);
                }
                _ => self.error(
                    a.value.span,
                    "`@dataclass` takes options such as `frozen=true`, `order=true`, `eq=false`, `repr=false`",
                    "`@dataclass` menerima pilihan seperti `frozen=benar`, `order=benar`, `eq=salah`, `repr=salah`",
                    ("write the option by name with `true` or `false`", "tulis pilihannya dengan nama dan `benar` atau `salah`"),
                ),
            }
        }
        let on = |n: &str| on.get(n).copied().unwrap_or(false);
        // `kind = "x"` above `name: str`: the first argument is `name`.
        c.fields.sort_by_key(|f| f.ty.is_none());
        let mut all = self.inherited_all(c);
        let inherits = !all.is_empty();
        let mut named = on("kw_only");
        for f in &mut c.fields {
            let Some(ty) = f.ty.clone() else { continue };
            named |= is_type(&ty, "KW_ONLY");
            if is_type(&ty, "ClassVar") || is_type(&ty, "KW_ONLY") {
                continue;
            }
            let mut field = DataField { name: f.name.clone(), ty: Some(ty).filter(|t| !is_any(t)), default: None, repr: true, compare: true, init: true, named };
            if let Some(e) = f.default.take() {
                f.default = self.field_call(e, &mut field);
            }
            field.default = f.default.clone();
            match all.iter_mut().find(|g| g.name.name == field.name.name) {
                Some(g) => *g = field,
                None => all.push(field),
            }
        }
        c.fields.retain(|f| f.ty.as_ref().is_none_or(|t| !is_type(t, "KW_ONLY")));
        // `case Token("num", n)`: fields that are no arguments by position have none here, those of any type do.
        let positions = c.fields.iter().any(|f| &*f.name.name == "__match_args__") || c.consts.iter().any(|k| &*k.0.name == "__match_args__");
        if !positions && all.iter().any(|f| f.named || !f.init || f.ty.is_none()) {
            let names: Vec<_> = all.iter().filter(|f| f.init && !f.named).map(|f| Expr { kind: ExprKind::Str(f.name.name.into()), span: at }).collect();
            if !names.is_empty() {
                c.consts.push((ident("__match_args__", at), None, Expr { kind: ExprKind::Tuple(names), span: at }));
            }
        }
        let has = |c: &ClassDef, n: &str| c.methods.iter().any(|m| &*m.name.name == n);
        let this = match c.generics.is_empty() {
            true => named_type(&c.name.name, at),
            false => {
                let args = c.generics.iter().map(|g| named_type(&g.name, at)).collect();
                TypeExpr { kind: TypeExprKind::Name { path: vec![c.name.clone()], args }, span: at }
            }
        };
        let me = || param("self", None, at);
        let ret = |e: Expr| vec![stmt(StmtKind::Return(Some(e)), at)];
        let kind = |k: ExprKind| Expr { kind: k, span: at };
        let mut out = vec![];
        let post = self.post_init(c);
        if let Some(PostInit::Inline(b)) = &post {
            self.posts.insert(c.name.name.clone(), b.clone());
        }
        // What a base class that is no data class has is not a parameter.
        // The fields of several base classes are in another order in memory.
        let plain_base = c.base.is_some() && (!inherits || !c.more.is_empty()) && !all.is_empty();
        let sets = !on("frozen") && self.has_setattr(c);
        if !has(c, "__init__") && (post.is_some() || plain_base || sets || self.base_has_init(c) || all.iter().any(|f| !f.init || f.named)) {
            let mut params = vec![me()];
            let mut body = vec![];
            let (last, first): (Vec<_>, Vec<_>) = all.iter().filter(|f| f.init).partition(|f| f.named);
            for f in first.into_iter().chain(last) {
                params.push(Param { default: f.default.clone(), named: f.named, ..param(f.name.name.clone(), f.ty.clone(), at) });
                body.push(stmt(StmtKind::Assign { targets: vec![attr("self", &f.name, at)], value: name(&f.name.name, at) }, at));
            }
            match post {
                Some(PostInit::Inline(mut b)) => {
                    // Its variables are not the parameters.
                    let own = scan::plain_locals(&b, &[], false);
                    let clash = |n: &Name| params.iter().any(|p| p.name.name == *n) && own.contains_key(n);
                    rewrite(&mut b, &mut |e| {
                        if let ExprKind::Name(n) = &mut e.kind {
                            if clash(n) {
                                *n = format!("{n}'").into();
                            }
                        }
                    });
                    body.append(&mut b);
                }
                Some(PostInit::Call) => body.push(stmt(StmtKind::Expr(call(attr("self", &ident("__post_init__", at), at), vec![], at)), at)),
                None => {}
            }
            out.push(method("__init__", params, None, body, at));
            self.with_init.insert(c.name.name.clone());
        }
        out.push(method("__is_data", vec![me()], None, vec![stmt(StmtKind::Pass, at)], at));
        if on("repr") && !has(c, "__repr__") {
            // The name of the class the object really has.
            let head = match c.generics.is_empty() {
                true => FPart::Expr { expr: call(name("type", at), vec![name("self", at)], at), spec: None },
                false => FPart::Lit(c.name.name.into()),
            };
            let mut parts = vec![head];
            let mut text = "(".to_string();
            for f in all.iter().filter(|f| f.repr) {
                parts.push(FPart::Lit(format!("{text}{}=", f.name.name).into()));
                parts.push(FPart::Expr { expr: call(name("repr", at), vec![attr("self", &f.name, at)], at), spec: None });
                text = ", ".into();
            }
            parts.push(FPart::Lit(if text == "(" { "()" } else { ")" }.into()));
            out.push(method("__repr__", vec![me()], Some("str"), ret(kind(ExprKind::FString(parts))), at));
        }
        let of = |o: &str| all.iter().filter(|f| f.compare).map(|f| attr(o, &f.name, at)).collect::<Vec<_>>();
        if on("eq") && !has(c, "__eq__") {
            // An override has the parameter type of the method in the base class.
            let root = if inherits && !c.is_struct { self.root(self.data_base(c)) } else { None };
            let class = |o: &str| call(name("type", at), vec![name(o, at)], at);
            let equal = |a: Expr, b: Expr| kind(ExprKind::Compare(Box::new(a), vec![(CmpOp::Eq, b)]));
            let mut tests = vec![];
            if !c.is_struct && c.generics.is_empty() {
                tests.push(equal(class("self"), class("other")));
            }
            if c.base.is_some() && !c.is_struct && c.generics.is_empty() {
                tests.push(call(name("isinstance", at), vec![name("other", at), name(&c.name.name, at)], at));
            }
            tests.extend(of("self").into_iter().zip(of("other")).map(|(a, b)| equal(a, b)));
            let all = tests.into_iter().reduce(|a, b| kind(ExprKind::And(Box::new(a), Box::new(b)))).unwrap_or(kind(ExprKind::Bool(true)));
            let other = param("other", Some(root.unwrap_or(this.clone())), at);
            out.push(method("__eq__", vec![me(), other], Some("bool"), ret(all), at));
        }
        let key = |o: &str| {
            let mut xs = of(o);
            match xs.len() {
                0 => kind(ExprKind::Bool(true)),
                1 => xs.remove(0),
                _ => kind(ExprKind::Tuple(xs)),
            }
        };
        if on("order") && !has(c, "__lt__") {
            let less = kind(ExprKind::Compare(Box::new(key("self")), vec![(CmpOp::Lt, key("other"))]));
            out.push(method("__lt__", vec![me(), param("other", Some(this.clone()), at)], Some("bool"), ret(less), at));
        }
        if (on("unsafe_hash") || (on("frozen") && on("eq"))) && !has(c, "__hash__") {
            out.push(method("__hash__", vec![me()], Some("int"), ret(call(name("hash", at), vec![key("self")], at)), at));
        }
        if on("frozen") {
            c.decorators.push(Decorator { expr: name("frozen", d.span), span: d.span });
        }
        c.methods.extend(out);
        let root = if inherits { self.root(self.data_base(c)) } else { None };
        self.roots.insert(c.name.name.clone(), root.unwrap_or(this));
        self.data.insert(c.name.name.clone(), all);
    }

    /// A class above this data class has an `__init__`: this one needs its own, with its own fields.
    fn base_has_init(&self, c: &ClassDef) -> bool {
        let has_init = |s: &Stmt, n: &Name| matches!(&s.kind, StmtKind::Class(c) if c.name.name == *n && c.methods.iter().any(|m| &*m.name.name == "__init__"));
        c.bases().any(|b| {
            let TypeExprKind::Name { path, .. } = &b.kind else { return false };
            let (m, n) = match self.own.get(&path[0].name) {
                Some(What::From(m, n)) if path.len() == 1 => (*m, n),
                Some(What::Module(m)) if path.len() == 2 => (*m, &path[1].name),
                _ => return path.len() == 1 && self.with_init.contains(&path[0].name),
            };
            self.mods[m.0 as usize].ast.body.iter().any(|s| has_init(s, n))
        })
    }

    /// The class or one above it has `__setattr__`, which also sees the values that the constructor sets.
    fn has_setattr(&self, c: &ClassDef) -> bool {
        let sets = |c: &ClassDef| c.methods.iter().any(|m| &*m.name.name == crate::attr_hooks::SET && m.params.len() == 3);
        let (mut at, mut module) = (c, None::<ModId>);
        for _ in 0..100 {
            if sets(at) {
                return true;
            }
            let Some(TypeExprKind::Name { path, .. }) = at.base.as_ref().map(|b| &b.kind) else { return false };
            let (m, n) = match self.own.get(&path[0].name) {
                Some(What::From(m, n)) if module.is_none() && path.len() == 1 => (Some(*m), n),
                Some(What::Module(m)) if module.is_none() && path.len() == 2 => (Some(*m), &path[1].name),
                _ if path.len() == 1 => (module, &path[0].name),
                _ => return false,
            };
            let there = |m: ModId| {
                self.mods[m.0 as usize].ast.body.iter().find_map(|s| match &s.kind {
                    StmtKind::Class(c) if c.name.name == *n => Some(&**c),
                    _ => None,
                })
            };
            let Some(next) = (match m {
                Some(m) => there(m),
                None => self.classes.get(n).map(|c| &**c),
            }) else {
                return false;
            };
            (at, module) = (next, m);
        }
        false
    }

    /// The `__post_init__` that the constructor of a data class has to run.
    fn post_init(&self, c: &ClassDef) -> Option<PostInit> {
        let base = match self.data_base(c).map(|b| &b.kind) {
            Some(TypeExprKind::Name { path, .. }) if path.len() == 1 && self.data.contains_key(&path[0].name) => self.posts.get(&path[0].name),
            Some(TypeExprKind::Name { path, .. }) => {
                let (m, n) = match self.own.get(&path[0].name) {
                    Some(What::From(m, n)) if path.len() == 1 => (*m, n),
                    Some(What::Module(m)) if path.len() == 2 => (*m, &path[1].name),
                    _ => return self.own_post_init(c, None),
                };
                let there = self.mods[m.0 as usize].ast.body.iter().any(|s| {
                    matches!(&s.kind, StmtKind::Class(c) if c.name.name == *n && c.methods.iter().any(|m| &*m.name.name == "__post_init__"))
                });
                return self.own_post_init(c, None).or(there.then_some(PostInit::Call));
            }
            _ => None,
        };
        self.own_post_init(c, base).or(base.cloned().map(PostInit::Inline))
    }

    fn own_post_init(&self, c: &ClassDef, base: Option<&Block>) -> Option<PostInit> {
        let f = c.methods.iter().find(|m| &*m.name.name == "__post_init__")?;
        fn returns(b: &Block) -> bool {
            b.iter().any(|s| matches!(s.kind, StmtKind::Return(_)) || scan::child_blocks(s).any(returns))
        }
        if returns(&f.body) {
            return Some(PostInit::Call);
        }
        // Fields that it introduces are known when its statements stand in `__init__`.
        let mut out = vec![];
        for s in &f.body {
            let inherits = matches!(&s.kind, StmtKind::Expr(Expr { kind: ExprKind::Call { callee, .. }, .. })
                if matches!(&callee.kind, ExprKind::Attr { obj, name, .. } if &*name.name == "__post_init__"
                    && matches!(&obj.kind, ExprKind::Call { callee, .. } if matches!(&callee.kind, ExprKind::Name(n) if &**n == "super"))));
            match base {
                Some(b) if inherits => out.extend(b.iter().cloned()),
                _ => out.push(s.clone()),
            }
        }
        Some(PostInit::Inline(out))
    }

    fn root(&self, base: Option<&TypeExpr>) -> Option<TypeExpr> {
        let known = match base.map(|b| &b.kind) {
            Some(TypeExprKind::Name { path, .. }) if path.len() == 1 => self.roots.get(&path[0].name),
            _ => None,
        };
        known.or(base).cloned()
    }

    /// `field(default_factory=list)` and `field(default=0)`: the default value they stand for.
    fn field_call(&mut self, e: Expr, f: &mut DataField) -> Option<Expr> {
        let ExprKind::Call { callee, args } = &e.kind else { return Some(e) };
        let is_field = match &callee.kind {
            ExprKind::Name(n) => match self.own.get(n) {
                Some(What::Std(s)) => &**s == "field",
                None => &**n == "field",
                _ => false,
            },
            ExprKind::Attr { obj, name, .. } => {
                &*name.name == "field" && matches!(&obj.kind, ExprKind::Name(m) if !matches!(self.own.get(m), Some(What::Value)))
            }
            _ => false,
        };
        if !is_field {
            return Some(e);
        }
        let mut value = None;
        for a in args {
            let n = a.name.as_ref().map_or("", |n| &n.name);
            match (n, &a.value.kind) {
                ("default", _) => value = Some(a.value.clone()),
                ("default_factory", ExprKind::Lambda { params, body: LambdaBody::Expr(x) }) if params.is_empty() => value = Some((**x).clone()),
                ("default_factory", _) => value = Some(call(a.value.clone(), vec![], a.value.span)),
                ("repr", ExprKind::Bool(b)) => f.repr = *b,
                ("compare", ExprKind::Bool(b)) => f.compare = *b,
                ("init", ExprKind::Bool(b)) => f.init = *b,
                ("kw_only", ExprKind::Bool(b)) => f.named = *b,
                ("hash", ExprKind::Bool(_)) | ("metadata", _) => {}
                _ => self.error(
                    a.value.span,
                    "`field` takes `default`, `default_factory`, `init`, `repr` and `compare`",
                    "`field` menerima `default`, `default_factory`, `init`, `repr`, dan `compare`",
                    ("for example `items: list[int] = field(default_factory=list)`", "misalnya `isi: list[int] = field(default_factory=list)`"),
                ),
            }
        }
        value
    }
}
