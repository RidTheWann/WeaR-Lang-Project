//! Python's `argparse` with fixed types. In a module that imports it, every parser gets a class for
//! its results, made from the calls of `add_argument` that belong to it:
//!
//! ```text
//! p = argparse.ArgumentParser()                 class Namespace(argparse.Namespace):
//! p.add_argument("name")                            name: str
//! p.add_argument("-n", type=int, default=1)    =>   n: int
//! p.add_argument("--out")                           out: str?
//! ```
//!
//! and each call passes a function that stores the value:
//!
//! ```text
//! p.__argument(["-n"], "n", type_name="int").preset(1, (text) => int(text), set).one((text) => int(text), none, set)
//!     where set = (ns, v) => { ns.n = v }
//! ```
//!
//! `std/argparse.wr` has the rest. A parser may pass through variables, fields, parameters and results
//! of functions; those that can meet (also a parser and its subcommands) share one class.

use crate::decorate::{call, ident, method, name, named_type, param, rewrite, stmt};
use crate::func_attrs::{defines, methods};
use crate::imported::{self, Imported};
use crate::modules::ModId;
use crate::scan::{self, Name};
use wear_syntax::map::{HashMap, HashSet};
use std::rc::Rc;
use wear_syntax::ast::*;
use wear_syntax::diag::Diag;
use wear_syntax::source::Span;

/// The name under which the generated code reaches the library, whatever the program calls it.
const LIB: &str = "argparse.lib";

/// Something a parser can be stored in.
#[derive(Clone, PartialEq, Eq, Hash)]
enum Node {
    /// Function (0: the module) and variable.
    Var(u32, Name),
    Field(Name),
    /// What functions and methods of this name return.
    Result(Name),
    /// `self` in a class made from `ArgumentParser`.
    Class(Name),
    /// A parser that this call makes.
    Made(Span),
}

/// Nodes that may hold the same parser.
#[derive(Default)]
struct Groups(HashMap<Node, Node>);

impl Groups {
    fn root(&self, n: &Node) -> Node {
        let mut n = n;
        while let Some(up) = self.0.get(n) {
            n = up;
        }
        n.clone()
    }

    fn join(&mut self, a: &Node, b: &Node) {
        let (a, b) = (self.root(a), self.root(b));
        if a != b {
            self.0.insert(a, b);
        }
    }
}

/// The type of one value of an argument.
#[derive(Clone)]
enum Base {
    /// `int`, `float`, `str`, `bool`
    Plain(Name),
    /// What this function returns for a text.
    Convert(Expr),
    /// The type of this expression.
    Like(Expr),
    Func(TypeExpr),
    /// Like this function, but some that stand in its place return nothing.
    Mixed(Expr),
    Unknown,
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    One,
    Many,
    Append,
    AppendMany,
    Extend,
    True,
    False,
    Const,
    AppendConst,
    Count,
    Boolean,
    Help,
    Version,
}

/// One call of `add_argument`, understood.
struct Argument<'a> {
    names: Vec<Name>,
    dest: Name,
    kind: Kind,
    base: Base,
    /// Lists around `base`.
    depth: usize,
    /// May be none in the result.
    optional: bool,
    span: Span,
    args: &'a [Arg],
}

struct Field {
    dest: Name,
    base: Base,
    depth: usize,
    optional: bool,
    /// Belongs to a subcommand: it has no value when another one is chosen.
    partial: bool,
    span: Span,
}

impl Field {
    /// A value that must be there but may not: kept in a field of its own and read through a property.
    fn guarded(&self) -> bool {
        !self.optional && (self.partial || !matches!(self.base, Base::Plain(_)))
    }
}

struct Family {
    class: Name,
    at: Span,
    fields: Vec<Field>,
}

struct Reader<'a> {
    lib: &'a Imported,
    /// Parsers that can meet, with their subcommands.
    family: Groups,
    /// Variables for the same parser: a subcommand is another one.
    same: Groups,
    funcs: HashMap<Name, Vec<&'a FuncDef>>,
    classes: HashMap<Name, &'a ClassDef>,
    scopes: Vec<(u32, HashSet<Name>)>,
    class: Option<Name>,
    /// Calls that make a parser, and among them those of `add_parser`.
    made: Vec<Span>,
    parts: Vec<Span>,
    /// `add_argument`, `add_subparsers` and `set_defaults` with the parser they are called on.
    calls: Vec<(&'a Expr, Option<Node>)>,
    /// `argparse.Namespace(a=1)`
    spaces: Vec<&'a Expr>,
}

impl<'a> Reader<'a> {
    fn is_parser_class(&self, n: &Name) -> bool {
        let mut n = n.clone();
        for _ in 0..20 {
            let Some(TypeExprKind::Name { path, .. }) = self.classes.get(&n).and_then(|c| c.base.as_ref()).map(|b| &b.kind) else { return false };
            if self.lib.real_type(path) == Some("ArgumentParser") {
                return true;
            }
            n = path[path.len() - 1].name.clone();
        }
        false
    }

    fn join(&mut self, a: Option<Node>, b: Option<Node>) {
        if let (Some(a), Some(b)) = (a, b) {
            self.family.join(&a, &b);
            self.same.join(&a, &b);
        }
    }

    fn var(&self, n: &Name) -> Node {
        if &**n == "self" {
            if let Some(c) = self.class.as_ref().filter(|c| self.is_parser_class(c)) {
                return Node::Class(c.clone());
            }
        }
        let scope = self.scopes.iter().rev().find(|s| s.1.contains(n)).map_or(0, |s| s.0);
        Node::Var(scope, n.clone())
    }

    /// Where the parser of this expression lives, if it can be one.
    fn node(&mut self, e: &'a Expr) -> Option<Node> {
        match &e.kind {
            ExprKind::Name(n) => Some(self.var(n)),
            ExprKind::Attr { name, .. } => Some(Node::Field(name.name.clone())),
            ExprKind::Index { obj, .. } => self.node(obj),
            ExprKind::Walrus { value, .. } => self.node(value),
            ExprKind::List(xs) | ExprKind::Tuple(xs) => self.nodes(xs.iter()),
            ExprKind::Dict(kvs) => self.nodes(kvs.iter().map(|kv| &kv.1)),
            ExprKind::Cond { then, other, .. } => self.nodes([&**then, &**other].into_iter()),
            ExprKind::Call { callee, .. } => {
                if self.lib.real(callee) == Some("ArgumentParser") {
                    return Some(Node::Made(e.span));
                }
                match &callee.kind {
                    ExprKind::Name(n) if self.is_parser_class(n) => {
                        self.join(Some(Node::Made(e.span)), Some(Node::Class(n.clone())));
                        Some(Node::Made(e.span))
                    }
                    ExprKind::Name(n) if self.funcs.contains_key(n) => Some(Node::Result(n.clone())),
                    ExprKind::Attr { obj, name, .. } => match &*name.name {
                        "add_argument_group" | "add_mutually_exclusive_group" | "add_subparsers" => self.node(obj),
                        "add_parser" => {
                            let made = Node::Made(e.span);
                            if let Some(n) = self.node(obj) {
                                self.family.join(&made, &n);
                            }
                            Some(made)
                        }
                        _ if self.funcs.contains_key(&name.name) => Some(Node::Result(name.name.clone())),
                        _ => None,
                    },
                    _ => None,
                }
            }
            _ => None,
        }
    }

    fn nodes(&mut self, es: impl Iterator<Item = &'a Expr>) -> Option<Node> {
        let found: Vec<Node> = es.filter_map(|e| self.node(e)).collect();
        for n in found.iter().skip(1) {
            self.join(Some(found[0].clone()), Some(n.clone()));
        }
        found.into_iter().next()
    }

    fn assign(&mut self, target: &'a Expr, value: Option<Node>) {
        match &target.kind {
            ExprKind::Tuple(ts) | ExprKind::List(ts) => ts.iter().for_each(|t| self.assign(t, value.clone())),
            _ => {
                let t = self.node(target);
                self.join(t, value);
            }
        }
    }

    fn func(&mut self, f: &'a FuncDef) {
        let mut names: HashSet<Name> = f.params.iter().map(|p| p.name.name.clone()).collect();
        names.extend(scan::plain_locals(&f.body, &[], false).into_keys());
        self.scopes.push((f.name.span.lo, names));
        self.block(&f.body, Some(&f.name.name));
        self.scopes.pop();
    }

    fn block(&mut self, b: &'a Block, func: Option<&Name>) {
        for s in b {
            for e in scan::stmt_exprs(s) {
                self.expr(e);
            }
            match &s.kind {
                StmtKind::Assign { targets, value } => {
                    let v = self.node(value);
                    targets.iter().for_each(|t| self.assign(t, v.clone()));
                }
                StmtKind::Decl { target, value: Some(value), .. } => {
                    let v = self.node(value);
                    self.assign(target, v);
                }
                StmtKind::For { target, iter, .. } => {
                    let v = self.node(iter);
                    self.assign(target, v);
                }
                StmtKind::Return(Some(e)) => {
                    let v = self.node(e);
                    self.join(func.map(|f| Node::Result(f.clone())), v);
                }
                StmtKind::Func(f) => self.func(f),
                StmtKind::Class(c) => {
                    let outer = self.class.replace(c.name.name.clone());
                    c.methods.iter().for_each(|m| self.func(m));
                    self.class = outer;
                }
                _ => {}
            }
            scan::child_blocks(s).for_each(|b| self.block(b, func));
        }
    }

    fn expr(&mut self, e: &'a Expr) {
        scan::each_child(e, &mut |x| self.expr(x));
        match &e.kind {
            ExprKind::Lambda { params, body } => {
                if let LambdaBody::Block(b) = body {
                    self.scopes.push((e.span.lo, params.iter().map(|p| p.name.name.clone()).collect()));
                    self.block(b, None);
                    self.scopes.pop();
                }
            }
            ExprKind::Walrus { name, value } => {
                let (n, v) = (self.var(&name.name), self.node(value));
                self.join(Some(n), v);
            }
            ExprKind::Call { callee, args } => {
                if self.lib.real(callee) == Some("Namespace") && args.iter().all(|a| a.name.is_some()) {
                    self.spaces.push(e);
                }
                let made = self.node(e);
                let mut known = vec![];
                if let Some(Node::Made(s)) = made {
                    self.made.push(s);
                    if let Some(parents) = args.iter().find(|a| a.name.as_ref().is_some_and(|n| &*n.name == "parents")) {
                        let p = self.node(&parents.value);
                        if let Some(p) = p {
                            self.family.join(&Node::Made(s), &p);
                        }
                    }
                }
                match &callee.kind {
                    ExprKind::Attr { obj, name, .. } => {
                        match &*name.name {
                            "add_argument" | "add_subparsers" | "set_defaults" => {
                                let n = self.node(obj);
                                self.calls.push((e, n));
                            }
                            "add_parser" => self.parts.push(e.span),
                            _ => {}
                        }
                        known.extend(self.funcs.get(&name.name).cloned().unwrap_or_default());
                    }
                    ExprKind::Name(n) => {
                        known.extend(self.funcs.get(n).cloned().unwrap_or_default());
                        if let Some(c) = self.classes.get(n) {
                            known.extend(c.methods.iter().filter(|m| &*m.name.name == "__init__").map(|m| &**m));
                        }
                    }
                    _ => {}
                }
                for f in known {
                    let skip = f.params.first().is_some_and(|p| &*p.name.name == "self") as usize;
                    for (i, a) in args.iter().enumerate() {
                        let p = match &a.name {
                            Some(n) => f.params.iter().find(|p| p.name.name == n.name),
                            None => f.params.get(i + skip),
                        };
                        if let Some(p) = p {
                            let (n, v) = (Node::Var(f.name.span.lo, p.name.name.clone()), self.node(&a.value));
                            self.join(Some(n), v);
                        }
                    }
                }
            }
            _ => {}
        }
    }
}

// ------------------------------------------------------- understanding calls

fn text_of(e: &Expr) -> Option<Name> {
    match &e.kind {
        ExprKind::Str(s) => Some(Name::new(s)),
        _ => None,
    }
}

fn get<'a>(args: &'a [Arg], n: &str) -> Option<&'a Expr> {
    args.iter().find(|a| a.name.as_ref().is_some_and(|x| &*x.name == n)).map(|a| &a.value)
}

fn is_none(e: &Expr) -> bool {
    matches!(e.kind, ExprKind::None)
}

fn plain(n: &str) -> Base {
    Base::Plain(n.into())
}

/// The type of a value that is written out; `Unknown` if there is nothing to see.
fn literal(e: &Expr) -> Base {
    match &e.kind {
        ExprKind::Int(_) => plain("int"),
        ExprKind::Float(_) => plain("float"),
        ExprKind::Str(_) | ExprKind::FString(_) => plain("str"),
        ExprKind::Bool(_) => plain("bool"),
        ExprKind::Unary(_, a) => literal(a),
        _ => Base::Unknown,
    }
}

struct Pass<'a> {
    lib: Imported,
    diags: &'a mut Vec<Diag>,
    families: Vec<Family>,
    /// Calls that make a parser or belong to one, by position.
    owner: HashMap<Span, usize>,
    /// Positions of calls on subcommands.
    partial: HashSet<Span>,
    /// Functions of `set_defaults(func=...)`: their first parameter is the result of the parser.
    handlers: HashMap<Name, usize>,
    /// Fields for such functions of which some return a value and some do not.
    mixed: HashSet<(usize, Name)>,
    /// Functions among them that return nothing.
    silent: HashSet<Name>,
    /// The file that the program starts with.
    program: String,
}

impl Pass<'_> {
    fn error(&mut self, span: Span, en: impl Into<String>, id: impl Into<String>, help: (&str, &str)) {
        self.diags.push(Diag::error(span, en, id).help(help.0, help.1));
    }

    /// `add_argument(...)`; none after an error.
    fn argument<'e>(&mut self, e: &'e Expr) -> Option<Argument<'e>> {
        let ExprKind::Call { args, .. } = &e.kind else { return None };
        let mut names = vec![];
        for a in args.iter().filter(|a| a.name.is_none()) {
            match text_of(&a.value) {
                Some(n) => names.push(n.clone()),
                None => {
                    self.error(
                        a.value.span,
                        "the name of an argument must be written out as a text",
                        "nama argumen harus ditulis langsung sebagai teks",
                        ("it becomes a field of the result, whose type is fixed when the program is compiled", "nama itu menjadi field pada hasilnya, yang tipenya sudah pasti saat program dikompilasi"),
                    );
                    return None;
                }
            }
        }
        let given = get(args, "dest");
        let option = names.first().is_some_and(|n| n.starts_with(['-', '+', '/']));
        let long = names.iter().find(|n| n.len() > 2 && n.as_bytes()[0] == n.as_bytes()[1]);
        let dest = match (given.map(text_of), long.or(names.first())) {
            (Some(Some(d)), _) => d.clone(),
            (None, Some(n)) if option => n.trim_start_matches(['-', '+', '/']).replace('-', "_").into(),
            (None, Some(n)) => n.clone(),
            _ => {
                self.error(
                    given.unwrap_or(e).span,
                    "an argument needs a name",
                    "argumen memerlukan nama",
                    ("for example `add_argument(\"--size\", type=int)`", "misalnya `add_argument(\"--size\", type=int)`"),
                );
                return None;
            }
        };
        let nargs = get(args, "nargs").filter(|n| !is_none(n));
        // One value, or a list; the text says whether it may be missing.
        let count = match nargs.map(|n| (&n.kind, self.lib.real(n).map(str::to_string))) {
            None => "",
            Some((ExprKind::Int(_), _)) => "n",
            Some((ExprKind::Str(s), _)) if matches!(&**s, "?" | "*" | "+" | "...") => match &**s {
                "..." => "*",
                s => s,
            },
            Some((_, Some(n))) => match &*n {
                "OPTIONAL" => "?",
                "ZERO_OR_MORE" | "REMAINDER" => "*",
                "ONE_OR_MORE" => "+",
                _ => "n",
            },
            Some(_) => {
                self.error(
                    nargs?.span,
                    "`nargs` must be a number, \"?\", \"*\" or \"+\" that is written out",
                    "`nargs` harus berupa bilangan, \"?\", \"*\", atau \"+\" yang ditulis langsung",
                    ("it decides whether the result is a list", "nilai itu menentukan apakah hasilnya berupa list"),
                );
                return None;
            }
        };
        let many = !matches!(count, "" | "?");
        let action = get(args, "action");
        let kind = match action {
            None => if many { Kind::Many } else { Kind::One },
            Some(a) => match (text_of(a).map(Name::as_str), self.lib.real(a)) {
                (Some("store"), _) => if many { Kind::Many } else { Kind::One },
                (Some("store_true"), _) => Kind::True,
                (Some("store_false"), _) => Kind::False,
                (Some("store_const"), _) => Kind::Const,
                (Some("append"), _) => if many { Kind::AppendMany } else { Kind::Append },
                (Some("append_const"), _) => Kind::AppendConst,
                (Some("extend"), _) => Kind::Extend,
                (Some("count"), _) => Kind::Count,
                (Some("help"), _) => Kind::Help,
                (Some("version"), _) => Kind::Version,
                (_, Some("BooleanOptionalAction")) => Kind::Boolean,
                (Some(t), _) => {
                    let (en, id) = (format!("unknown action \"{t}\""), format!("action \"{t}\" tidak dikenal"));
                    self.error(a.span, en, id, ("one of store, store_true, store_false, store_const, append, append_const, extend, count, help, version", "salah satu dari store, store_true, store_false, store_const, append, append_const, extend, count, help, version"));
                    return None;
                }
                _ => {
                    self.error(
                        a.span,
                        "actions of your own are not supported",
                        "action buatan sendiri tidak didukung",
                        ("use `type=` with a function, or look at the value after `parse_args()`", "pakai `type=` dengan sebuah fungsi, atau olah nilainya setelah `parse_args()`"),
                    );
                    return None;
                }
            },
        };
        let constant = |e: Option<&Expr>| match e {
            Some(e) => match literal(e) {
                Base::Unknown => Base::Like(e.clone()),
                b => b,
            },
            None => Base::Unknown,
        };
        let base = match kind {
            Kind::True | Kind::False | Kind::Boolean => plain("bool"),
            Kind::Count => plain("int"),
            Kind::Const | Kind::AppendConst => constant(get(args, "const")),
            _ => match get(args, "type").filter(|t| !is_none(t)) {
                None => plain("str"),
                Some(t) => match &t.kind {
                    ExprKind::Name(n) if matches!(&**n, "int" | "float" | "str" | "bool") => Base::Plain(n.clone()),
                    _ => Base::Convert(t.clone()),
                },
            },
        };
        let depth = match kind {
            Kind::Many | Kind::Append | Kind::Extend | Kind::AppendConst => 1,
            Kind::AppendMany => 2,
            _ => 0,
        };
        let default = get(args, "default");
        let required = match get(args, "required") {
            Some(r) => matches!(r.kind, ExprKind::Bool(true)),
            None => !option && !matches!(count, "?" | "*"),
        };
        let optional = match default {
            Some(d) if is_none(d) || self.lib.real(d) == Some("SUPPRESS") || maybe_none(d) => !required,
            Some(_) => false,
            None => !(required || matches!(kind, Kind::True | Kind::False) || !option && count == "*"),
        };
        if let (Some(d), Base::Plain(b)) = (default, &base) {
            if let Base::Plain(found) = literal(d) {
                let fits = found == *b || depth > 0 || &**b == "float" && &*found == "int" || &*found == "str";
                if !fits && matches!(kind, Kind::One) {
                    let (d, b) = (d.span, b.clone());
                    let help = (format!("write `type={found}`"), format!("tulis `type={found}`"));
                    self.error(
                        d,
                        format!("the default is `{found}`, but the argument itself is `{b}`"),
                        format!("nilai bakunya `{found}`, tetapi argumennya sendiri `{b}`"),
                        (&help.0, &help.1),
                    );
                    return None;
                }
            }
        }
        Some(Argument { names, dest, kind, base, depth, optional, span: e.span, args })
    }

    fn add(&mut self, family: usize, f: Field) {
        let fields = &mut self.families[family].fields;
        let Some(old) = fields.iter_mut().find(|o| o.dest == f.dest) else {
            fields.push(f);
            return;
        };
        old.optional |= f.optional;
        old.partial &= f.partial;
        let fits = match (&old.base, &f.base) {
            (_, Base::Unknown) => true,
            (Base::Unknown, _) => {
                (old.base, old.depth) = (f.base.clone(), f.depth);
                true
            }
            (Base::Plain(a), Base::Plain(b)) => a == b && old.depth == f.depth,
            (Base::Func(_), _) => true,
            (_, Base::Func(_)) => {
                old.base = f.base.clone();
                true
            }
            _ => old.depth == f.depth,
        };
        if !fits {
            let n = f.dest.clone();
            let first = old.span;
            self.diags.push(
                Diag::error(f.span, format!("`{n}` has another type here"), format!("`{n}` bertipe lain di sini"))
                    .note(first, "the first argument with this name", "argumen pertama dengan nama ini")
                    .help("give one of them another name with `dest=`", "beri salah satunya nama lain dengan `dest=`"),
            );
        }
    }
}

/// `os.environ.get("X")` and `os.getenv("X")` may be none.
fn maybe_none(e: &Expr) -> bool {
    match &e.kind {
        ExprKind::Call { callee, args } => args.len() == 1 && matches!(&callee.kind, ExprKind::Attr { name, .. } if matches!(&*name.name, "get" | "getenv")),
        _ => false,
    }
}

// ----------------------------------------------------------- building blocks

pub fn expr(kind: ExprKind, span: Span) -> Expr {
    Expr { kind, span }
}
pub fn text(s: impl Into<Rc<str>>, span: Span) -> Expr {
    expr(ExprKind::Str(s.into()), span)
}
pub fn field(obj: Expr, n: &str, span: Span) -> Expr {
    expr(ExprKind::Attr { obj: Box::new(obj), name: ident(n, span), optional: false }, span)
}
fn library(n: &str, span: Span) -> Expr {
    field(name(LIB, span), n, span)
}
fn library_type(n: &str, args: Vec<TypeExpr>, span: Span) -> TypeExpr {
    TypeExpr { kind: TypeExprKind::Name { path: vec![ident(LIB, span), ident(n, span)], args }, span }
}
pub fn optional(t: TypeExpr) -> TypeExpr {
    let span = t.span;
    TypeExpr { kind: TypeExprKind::Optional(Box::new(t)), span }
}
fn lists(t: TypeExpr, depth: usize) -> TypeExpr {
    let span = t.span;
    (0..depth).fold(t, |t, _| TypeExpr { kind: TypeExprKind::Name { path: vec![ident("list", span)], args: vec![t] }, span })
}
pub fn with(name: &str, value: Expr) -> Arg {
    let span = value.span;
    Arg { name: Some(ident(name, span)), value }
}
pub fn lambda(params: Vec<Param>, body: LambdaBody, span: Span) -> Expr {
    expr(ExprKind::Lambda { params, body }, span)
}
pub fn method_call(obj: Expr, n: &str, args: Vec<Expr>, span: Span) -> Expr {
    call(field(obj, n, span), args, span)
}

/// `(text: str) => T(text)`
fn converter(base: &Base, span: Span) -> Expr {
    let from = |f: Expr| {
        let body = call(f, vec![name("text", span)], span);
        lambda(vec![param("text", Some(named_type("str", span)), span)], LambdaBody::Expr(Box::new(body)), span)
    };
    match base {
        Base::Convert(e) => match &e.kind {
            ExprKind::Lambda { params, body } => {
                let mut params = params.clone();
                if let [p] = &mut params[..] {
                    p.ty.get_or_insert(named_type("str", span));
                }
                lambda(params, body.clone(), e.span)
            }
            _ => from(e.clone()),
        },
        Base::Plain(n) if &**n != "str" => from(name(n, span)),
        _ => lambda(vec![param("text", Some(named_type("str", span)), span)], LambdaBody::Expr(Box::new(name("text", span))), span),
    }
}

/// `__name__` of what stands behind `type=`.
fn type_name(args: &[Arg]) -> Option<Name> {
    match &get(args, "type")?.kind {
        ExprKind::Name(n) => Some(n.clone()),
        ExprKind::Attr { name, .. } => Some(name.name.clone()),
        ExprKind::Lambda { .. } => Some("<lambda>".into()),
        ExprKind::Call { callee, .. } => match &callee.kind {
            ExprKind::Name(n) => Some(n.clone()),
            ExprKind::Attr { name, .. } => Some(name.name.clone()),
            _ => None,
        },
        _ => None,
    }
}

impl Pass<'_> {
    /// `(ns: C, v) => { ns.dest = <value> }`; `value` gets the old value and `v`.
    fn setter(&self, family: usize, dest: &Name, takes: bool, value: impl FnOnce(Expr, Expr) -> Expr, span: Span) -> Expr {
        let class = named_type(&self.families[family].class, span);
        let place = || field(name("ns", span), dest, span);
        let mut params = vec![param("ns", Some(class), span)];
        if takes {
            params.push(param("v", None, span));
        }
        let body = stmt(StmtKind::Assign { targets: vec![place()], value: value(place(), name("v", span)) }, span);
        lambda(params, LambdaBody::Block(Rc::new(vec![body])), span)
    }

    /// `parser.add_argument(...)`
    fn rewrite_argument(&mut self, e: &Expr, family: usize) -> Option<Expr> {
        let ExprKind::Call { callee, .. } = &e.kind else { return None };
        let ExprKind::Attr { obj, .. } = &callee.kind else { return None };
        let a = self.argument(e)?;
        let at = a.span;
        let args = a.args;
        let shown = match a.kind {
            Kind::Help => "help",
            Kind::Version => "version",
            Kind::Boolean => "boolean",
            Kind::True | Kind::False | Kind::Const | Kind::AppendConst | Kind::Count => "flag",
            _ => "store",
        };
        let silent = matches!(a.kind, Kind::Help | Kind::Version);
        let names = a.names.iter().map(|n| text(n.clone(), at)).collect();
        let dest = if silent { text("==SUPPRESS==", at) } else { text(a.dest.clone(), at) };
        let mut first: Vec<Arg> = vec![expr(ExprKind::List(names), at), dest, text(shown, at)].into_iter().map(|value| Arg { name: None, value }).collect();
        if let Some(t) = type_name(args) {
            first.push(with("type_name", text(t, at)));
        }
        for n in ["nargs", "metavar", "help", "required", "deprecated", "version"] {
            if let Some(v) = get(args, n) {
                first.push(with(n, v.clone()));
            }
        }
        let made = expr(ExprKind::Call { callee: Box::new(field((**obj).clone(), "__argument", callee.span)), args: first }, at);
        if silent {
            return Some(made);
        }
        let maybe = self.families[family].fields.iter().any(|f| f.dest == a.dest && f.optional);
        let current = |old: Expr, empty: ExprKind| if maybe { expr(ExprKind::Coalesce(Box::new(old), Box::new(expr(empty, at))), at) } else { old };
        let star = |x: Expr| expr(ExprKind::Star(Box::new(x)), at);
        let store = |pass: &Self, span: Span| pass.setter(family, &a.dest, true, |_, v| v, span);
        let mut made = made;
        let convert = converter(&a.base, get(args, "type").map_or(at, |t| t.span));
        let default = get(args, "default");
        let preset = match default {
            Some(d) if is_none(d) => None,
            Some(d) if self.lib.real(d) == Some("SUPPRESS") => {
                made = method_call(made, "suppressed", vec![], at);
                None
            }
            Some(d) => match &d.kind {
                // Python does not mind a tuple as the default of a list.
                ExprKind::Tuple(xs) if a.depth > 0 => Some(expr(ExprKind::List(xs.clone()), d.span)),
                _ => Some(d.clone()),
            },
            None => match a.kind {
                Kind::True => Some(expr(ExprKind::Bool(false), at)),
                Kind::False => Some(expr(ExprKind::Bool(true), at)),
                _ if a.depth > 0 && !a.optional && !a.names[0].starts_with('-') && matches!(get(args, "nargs").map(|n| &n.kind), Some(ExprKind::Str(s)) if &**s == "*" || &**s == "...") => {
                    Some(expr(ExprKind::List(vec![]), at))
                }
                _ => None,
            },
        };
        if let Some(d) = preset {
            let span = d.span;
            let whole = if a.depth > 0 { converter(&plain("str"), at) } else { convert.clone() };
            made = method_call(made, "preset", vec![d, whole, store(self, span)], span);
            if default.is_none() && a.depth > 0 {
                made = method_call(made, "implied", vec![], span);
            }
        }
        if let (Some(c), Kind::One) = (get(args, "const"), a.kind) {
            made = method_call(made, "const", vec![c.clone(), store(self, c.span)], at);
        }
        let choices = get(args, "choices").cloned().unwrap_or(expr(ExprKind::None, at));
        let (end, args) = match a.kind {
            Kind::One => ("one", vec![convert, choices, store(self, at)]),
            Kind::Many => ("many", vec![convert, choices, store(self, at)]),
            Kind::Append | Kind::AppendMany | Kind::Extend => {
                let set = self.setter(
                    family,
                    &a.dest,
                    true,
                    |old, v| {
                        let v = if a.kind == Kind::Extend { star(v) } else { v };
                        expr(ExprKind::List(vec![star(current(old, ExprKind::List(vec![]))), v]), at)
                    },
                    at,
                );
                (if a.kind == Kind::Append { "one" } else { "many" }, vec![convert, choices, set])
            }
            Kind::Boolean => ("boolean", vec![store(self, at)]),
            _ => {
                let constant = get(args, "const").cloned().unwrap_or(expr(ExprKind::None, at));
                let set = self.setter(
                    family,
                    &a.dest,
                    false,
                    |old, _| match a.kind {
                        Kind::True => expr(ExprKind::Bool(true), at),
                        Kind::False => expr(ExprKind::Bool(false), at),
                        Kind::Count => {
                            let one = expr(ExprKind::Int(1), at);
                            expr(ExprKind::Binary(BinOp::Add, Box::new(current(old, ExprKind::Int(0))), Box::new(one)), at)
                        }
                        Kind::AppendConst => expr(ExprKind::List(vec![star(current(old, ExprKind::List(vec![]))), constant]), at),
                        _ => constant,
                    },
                    at,
                );
                ("flag", vec![set])
            }
        };
        Some(method_call(made, end, args, at))
    }

    /// `parser.add_subparsers(...)`
    fn rewrite_subparsers(&mut self, e: &Expr, family: usize) -> Option<Expr> {
        let ExprKind::Call { callee, args } = &e.kind else { return None };
        let ExprKind::Attr { obj, .. } = &callee.kind else { return None };
        let at = e.span;
        let set = match get(args, "dest").and_then(text_of) {
            Some(d) => self.setter(family, &d, true, |_, v| v, at),
            None => {
                let class = named_type(&self.families[family].class, at);
                let pass = vec![stmt(StmtKind::Pass, at)];
                lambda(vec![param("ns", Some(class), at), param("v", Some(named_type("str", at)), at)], LambdaBody::Block(Rc::new(pass)), at)
            }
        };
        let mut all = vec![Arg { name: None, value: set }];
        all.extend(args.iter().filter(|a| !a.name.as_ref().is_some_and(|n| matches!(&*n.name, "parser_class" | "action"))).cloned());
        Some(expr(ExprKind::Call { callee: Box::new(field((**obj).clone(), "__subparsers", callee.span)), args: all }, at))
    }

    /// `parser.set_defaults(a=1, func=run)`
    fn rewrite_defaults(&mut self, e: &Expr, family: usize) -> Option<Expr> {
        let ExprKind::Call { callee, args } = &e.kind else { return None };
        let ExprKind::Attr { obj, .. } = &callee.kind else { return None };
        let mut out = (**obj).clone();
        for a in args {
            let n = a.name.as_ref()?;
            let at = a.value.span;
            let mut value = a.value.clone();
            self.handler_lambda(&mut value, family);
            if self.mixed.contains(&(family, n.name.clone())) {
                value = self.with_result(value, family);
            }
            let set = self.setter(family, &n.name, true, |_, v| v, at);
            out = method_call(out, "__preset", vec![text(n.name.clone(), n.span), value, set], at);
        }
        Some(out)
    }

    /// `(ns) => { f(ns); return none }` for a function that returns nothing, `(ns) => f(ns)` for the others.
    fn with_result(&self, f: Expr, family: usize) -> Expr {
        let at = f.span;
        let empty = matches!(&f.kind, ExprKind::Name(n) | ExprKind::Attr { name: Ident { name: n, .. }, .. } if self.silent.contains(n));
        let made = call(f, vec![name("ns", at)], at);
        let body = if empty {
            LambdaBody::Block(Rc::new(vec![stmt(StmtKind::Expr(made), at), stmt(StmtKind::Return(Some(expr(ExprKind::None, at))), at)]))
        } else {
            // The type of the result becomes `R?`.
            let cond = Box::new(expr(ExprKind::Bool(true), at));
            LambdaBody::Expr(Box::new(expr(ExprKind::Cond { cond, then: Box::new(made), other: Box::new(expr(ExprKind::None, at)) }, at)))
        };
        lambda(vec![param("ns", Some(named_type(&self.families[family].class, at)), at)], body, at)
    }

    /// `argparse.Namespace(a=1, b="x")`
    fn rewrite_space(&mut self, e: &Expr, family: usize) -> Option<Expr> {
        let ExprKind::Call { args, .. } = &e.kind else { return None };
        let at = e.span;
        let class = &self.families[family].class;
        let names = args.iter().filter_map(|a| a.name.as_ref()).map(|n| text(n.name.clone(), n.span)).collect();
        let mut fill: Vec<Stmt> = args
            .iter()
            .filter_map(|a| {
                let n = a.name.as_ref()?;
                Some(stmt(StmtKind::Assign { targets: vec![field(name("ns", n.span), &n.name, n.span)], value: a.value.clone() }, a.value.span))
            })
            .collect();
        fill.push(stmt(StmtKind::Pass, at));
        let fill = lambda(vec![param("ns", Some(named_type(class, at)), at)], LambdaBody::Block(Rc::new(fill)), at);
        Some(call(library("_filled", at), vec![call(name(class, at), vec![], at), expr(ExprKind::List(names), at), fill], at))
    }

    /// `func=lambda args: ...` takes the result of the parser.
    fn handler_lambda(&self, e: &mut Expr, family: usize) {
        if let ExprKind::Lambda { params, .. } = &mut e.kind {
            if let [p] = &mut params[..] {
                p.ty.get_or_insert(named_type(&self.families[family].class, p.name.span));
            }
        }
    }

    // -------------------------------------------------------- the classes

    fn class(&self, f: &Family) -> ClassDef {
        let at = f.at;
        let me = || name("self", at);
        let mut fields = vec![];
        let mut start = vec![];
        let mut methods = vec![];
        let mut shown = vec![];
        for x in &f.fields {
            let (n, at) = (&x.dest, x.span);
            let slot: Name = if x.guarded() { format!("{n}.value").into() } else { n.clone() };
            let known = match &x.base {
                Base::Plain(p) => Some(named_type(p, at)),
                Base::Func(t) => Some(t.clone()),
                Base::Unknown => Some(named_type("str", at)),
                _ => None,
            };
            match known {
                Some(t) => {
                    let mut t = lists(t, x.depth);
                    if x.guarded() {
                        t = TypeExpr { kind: TypeExprKind::Tuple(vec![t]), span: at };
                    }
                    let t = if x.optional || x.guarded() { optional(t) } else { t };
                    fields.push(FieldDef { name: ident(slot.clone(), at), ty: Some(t), default: None });
                }
                None => {
                    let (how, value) = match &x.base {
                        Base::Convert(_) => ("_of", converter(&x.base, at)),
                        Base::Like(e) => ("_like", lambda(vec![], LambdaBody::Expr(Box::new(e.clone())), at)),
                        Base::Mixed(e) => ("_like", lambda(vec![], LambdaBody::Expr(Box::new(e.clone())), at)),
                        _ => continue,
                    };
                    let more = if x.guarded() { "_kept" } else { "" };
                    let end = if matches!(x.base, Base::Mixed(_)) { "_mixed" } else { ["", "_list", "_lists"][x.depth.min(2)] };
                    let value = call(library(&format!("{how}{more}{end}"), at), vec![value], at);
                    start.push(stmt(StmtKind::Assign { targets: vec![field(me(), &slot, at)], value }, at));
                }
            }
            if x.guarded() {
                let marked = |mut f: Rc<FuncDef>, mark: Expr| {
                    Rc::make_mut(&mut f).decorators.push(Decorator { expr: mark, span: at });
                    f
                };
                let value = || field(me(), &slot, at);
                let missing = expr(ExprKind::Compare(Box::new(value()), vec![(CmpOp::Is, expr(ExprKind::None, at))]), at);
                let error = call(name("AttributeError", at), vec![text(format!("'Namespace' object has no attribute '{n}'"), at)], at);
                let get = vec![
                    stmt(StmtKind::If { branches: vec![(missing, vec![stmt(StmtKind::Raise(Some(error), None), at)])], orelse: None }, at),
                    stmt(StmtKind::Return(Some(expr(ExprKind::Index { obj: Box::new(value()), index: Box::new(expr(ExprKind::Int(0), at)) }, at))), at),
                ];
                methods.push(marked(method(n, vec![param("self", None, at)], None, get, at), name("property", at)));
                let one = expr(ExprKind::Tuple(vec![name("v", at)]), at);
                let set = vec![stmt(StmtKind::Assign { targets: vec![value()], value: one }, at)];
                methods.push(marked(method(n, vec![param("self", None, at), param("v", None, at)], None, set, at), field(name(n, at), "setter", at)));
            }
            let is = expr(ExprKind::Compare(Box::new(name("name", at)), vec![(CmpOp::Eq, text(n.clone(), at))]), at);
            let value = call(library("_text", at), vec![field(me(), n, at), name("plain", at)], at);
            shown.push(stmt(StmtKind::If { branches: vec![(is, vec![stmt(StmtKind::Return(Some(value)), at)])], orelse: None }, at));
        }
        shown.push(stmt(StmtKind::Return(Some(text("", at))), at));
        start.push(stmt(StmtKind::Pass, at));
        methods.push(method("__init__", vec![param("self", None, at)], None, start, at));
        let given = |n: &str, ty: &str| param(n, Some(named_type(ty, at)), at);
        methods.push(method("__show", vec![param("self", None, at), given("name", "str"), given("plain", "bool")], Some("str"), shown, at));
        ClassDef {
            name: ident(f.class.clone(), at),
            generics: vec![],
            protocol: false,
            is_struct: false,
            base: Some(library_type("Namespace", vec![], at)),
            more: vec![],
            unsaid: vec![],
            options: vec![],
            fields,
            consts: vec![],
            methods,
            decorators: vec![],
            doc: None,
            span: at,
        }
    }

    // --------------------------------------------------------- annotations

    /// `argparse.Namespace` in a type becomes the class of the only family. False: there is no only one.
    fn annotation(&self, t: &mut TypeExpr) -> bool {
        let span = t.span;
        match &mut t.kind {
            TypeExprKind::Name { path, args } => {
                let Some(real) = self.lib.real_type(path) else {
                    return args.iter_mut().fold(true, |ok, a| self.annotation(a) && ok);
                };
                let [f] = &self.families[..] else { return false };
                let class = named_type(&f.class, span);
                *t = match real {
                    "Namespace" => class,
                    "ArgumentParser" => library_type("ArgumentParser", vec![class], span),
                    "_SubParsersAction" => library_type("_SubParsers", vec![class], span),
                    "_ArgumentGroup" | "_MutuallyExclusiveGroup" => library_type("_Group", vec![class], span),
                    _ => return true,
                };
                true
            }
            TypeExprKind::Optional(a) | TypeExprKind::Weak(a) => self.annotation(a),
            TypeExprKind::Func { params, ret } => {
                let ok = params.iter_mut().fold(true, |ok, a| self.annotation(a) && ok);
                ret.as_mut().is_none_or(|r| self.annotation(r)) && ok
            }
            TypeExprKind::Tuple(ts) => ts.iter_mut().fold(true, |ok, a| self.annotation(a) && ok),
        }
    }

    fn func(&mut self, f: &mut Rc<FuncDef>) {
        let f = Rc::make_mut(f);
        let handler = self.handlers.get(&f.name.name).copied();
        let skip = f.params.first().is_some_and(|p| &*p.name.name == "self") as usize;
        for (i, p) in f.params.iter_mut().enumerate() {
            if p.ty.as_mut().is_some_and(|t| !self.annotation(t)) {
                p.ty = None;
            }
            if let (Some(family), true, None) = (handler, i == skip, &p.ty) {
                p.ty = Some(named_type(&self.families[family].class, p.name.span));
            }
        }
        if f.ret.as_mut().is_some_and(|t| !self.annotation(t)) {
            f.ret = None;
        }
        self.block(&mut f.body);
    }

    fn block(&mut self, b: &mut Block) {
        for s in b {
            match &mut s.kind {
                StmtKind::Func(f) => self.func(f),
                StmtKind::Class(c) => {
                    let c = Rc::make_mut(c);
                    if let Some(t) = &mut c.base {
                        if !self.annotation(t) {
                            let at = t.span;
                            self.error(
                                at,
                                "the compiler does not see which arguments this parser has",
                                "kompilator tidak melihat argumen apa saja yang dimiliki parser ini",
                                ("create it and call `add_argument` in this file, for one parser only", "buat parser itu dan panggil `add_argument` di berkas ini, untuk satu parser saja"),
                            );
                        }
                    }
                    for f in &mut c.fields {
                        if let Some(t) = &mut f.ty {
                            self.annotation(t);
                        }
                    }
                    c.methods.iter_mut().for_each(|m| self.func(m));
                }
                StmtKind::Decl { ty, value, .. } => {
                    if ty.as_mut().is_some_and(|t| !self.annotation(t)) && value.is_some() {
                        *ty = None;
                    }
                }
                StmtKind::Try { handlers, .. } => {
                    for h in handlers {
                        h.types.iter_mut().for_each(|t| {
                            self.annotation(t);
                        });
                    }
                }
                _ => {}
            }
            crate::decorate::exprs_mut(s, &mut |e| self.expr(e));
            crate::decorate::blocks_mut(s, &mut |b| self.block(b));
        }
    }

    fn expr(&mut self, e: &mut Expr) {
        crate::decorate::parts_mut(e, &mut |x| self.expr(x));
        let span = e.span;
        match &mut e.kind {
            ExprKind::Lambda { body: LambdaBody::Block(b), .. } => self.block(Rc::make_mut(b)),
            ExprKind::Call { callee, args } => {
                if let ExprKind::Name(n) = &callee.kind {
                    let field_of = |x: &Expr| text_of(x);
                    match (&**n, &args[..]) {
                        ("vars", [a]) => {
                            *e = method_call(a.value.clone(), "__dict", vec![], span);
                            return;
                        }
                        ("hasattr", [a, b]) if field_of(&b.value).is_some() => {
                            *e = method_call(a.value.clone(), "__has", vec![b.value.clone()], span);
                            return;
                        }
                        ("getattr", [a, b, rest @ ..]) if rest.len() < 2 => {
                            if let Some(n) = field_of(&b.value) {
                                let read = field(a.value.clone(), &n, span);
                                let known = self.families.iter().any(|f| f.fields.iter().any(|x| x.dest == n));
                                *e = match rest {
                                    [] => read,
                                    [d] if !known => d.value.clone(),
                                    [d, ..] => {
                                        let cond = Box::new(method_call(a.value.clone(), "__has", vec![b.value.clone()], span));
                                        expr(ExprKind::Cond { cond, then: Box::new(read), other: Box::new(d.value.clone()) }, span)
                                    }
                                };
                                return;
                            }
                        }
                        _ => {}
                    }
                }
                let Some(&family) = self.owner.get(&span) else { return };
                let what = match &callee.kind {
                    ExprKind::Attr { name, .. } => name.name.clone(),
                    _ => "".into(),
                };
                let new = match &*what {
                    _ if self.lib.real(callee) == Some("Namespace") => self.rewrite_space(e, family),
                    "add_argument" => self.rewrite_argument(e, family),
                    "add_subparsers" => self.rewrite_subparsers(e, family),
                    "set_defaults" => self.rewrite_defaults(e, family),
                    "add_parser" => None,
                    _ => {
                        if let Some(d) = get(args, "argument_default").filter(|d| !is_none(d) && self.lib.real(d) != Some("SUPPRESS")) {
                            let at = d.span;
                            self.error(
                                at,
                                "`argument_default` can only be `argparse.SUPPRESS`",
                                "`argument_default` hanya bisa `argparse.SUPPRESS`",
                                ("give `default=` to each argument", "beri `default=` pada setiap argumen"),
                            );
                        }
                        let class = &self.families[family].class;
                        let mut made = e.clone();
                        if let ExprKind::Call { callee, .. } = &mut made.kind {
                            if self.lib.real(callee) == Some("ArgumentParser") {
                                let index = Box::new(name(class, span));
                                **callee = expr(ExprKind::Index { obj: callee.clone(), index }, callee.span);
                            }
                        }
                        let make = lambda(vec![], LambdaBody::Expr(Box::new(call(name(class, span), vec![], span))), span);
                        Some(call(library("_ready", span), vec![made, make, text(&*self.program, span)], span))
                    }
                };
                if let Some(new) = new {
                    *e = new;
                }
            }
            _ => {}
        }
    }
}

/// `type=bulat` is `type=int`, also in the messages of the parser.
fn english_types(b: &mut Block) {
    let mut names = vec![("bulat", "int"), ("desimal", "float"), ("teks", "str"), ("logika", "bool")];
    names.retain(|n| !defines(b, n.0));
    let mut f = |e: &mut Expr| {
        let ExprKind::Call { args, .. } = &mut e.kind else { return };
        for a in args.iter_mut().filter(|a| a.name.as_ref().is_some_and(|n| &*n.name == "type")) {
            let ExprKind::Name(n) = &mut a.value.kind else { continue };
            if let Some((_, en)) = names.iter().find(|x| *x.0 == **n) {
                *n = (*en).into();
            }
        }
    };
    rewrite(b, &mut f);
    methods(b, &mut |m| rewrite(&mut m.body, &mut f));
}

/// Gives the parsers of a module that imports `argparse` classes for their results. `program` is the
/// name that the help shows for the program.
pub fn run(ast: &mut Module, imports: &mut HashMap<Span, ModId>, program: &str, diags: &mut Vec<Diag>) {
    let Some((lib, module, at)) = imported::find(ast, imports, "argparse", &["ArgumentParser", "Namespace"]) else { return };
    english_types(&mut ast.body);

    let mut reader = Reader {
        lib: &lib,
        family: Groups::default(),
        same: Groups::default(),
        funcs: HashMap::default(),
        classes: HashMap::default(),
        scopes: vec![],
        class: None,
        made: vec![],
        parts: vec![],
        calls: vec![],
        spaces: vec![],
    };
    for s in &ast.body {
        match &s.kind {
            StmtKind::Func(f) => reader.funcs.entry(f.name.name.clone()).or_default().push(f),
            StmtKind::Class(c) => {
                reader.classes.insert(c.name.name.clone(), c);
                for m in &c.methods {
                    reader.funcs.entry(m.name.name.clone()).or_default().push(m);
                }
            }
            _ => {}
        }
    }
    reader.block(&ast.body, None);
    let Reader { family, same, funcs, classes, made, parts, calls, spaces, .. } = reader;

    // One class for every group of parsers that can meet.
    let taken: HashSet<Name> = classes.keys().cloned().chain(lib.names.keys().cloned()).collect();
    let mut roots: Vec<Node> = vec![];
    let mut families: Vec<Family> = vec![];
    let mut owner = HashMap::default();
    for span in &made {
        if parts.contains(span) {
            continue;
        }
        let root = family.root(&Node::Made(*span));
        let i = roots.iter().position(|r| *r == root).unwrap_or_else(|| {
            let n = families.len();
            let plain = n == 0 && !taken.contains("Namespace");
            let class = if plain { "Namespace".into() } else { format!("Namespace.{}", n + 1).into() };
            roots.push(root);
            families.push(Family { class, at: *span, fields: vec![] });
            n
        });
        owner.insert(*span, i);
    }
    let sub_roots: HashSet<Node> = parts.iter().map(|s| same.root(&Node::Made(*s))).collect();
    let mut partial = HashSet::default();
    let mut lost = vec![];
    for (e, node) in &calls {
        let place = node.as_ref().map(|n| family.root(n));
        let known = place.and_then(|p| roots.iter().position(|r| *r == p));
        match known.or(if roots.len() == 1 { Some(0) } else { None }) {
            Some(i) => {
                owner.insert(e.span, i);
                if node.as_ref().is_some_and(|n| sub_roots.contains(&same.root(n))) {
                    partial.insert(e.span);
                }
            }
            None => lost.push(e.span),
        }
    }

    // The fields, from the calls in the order of the program.
    if let (Some(first), true) = (spaces.first(), families.is_empty()) {
        let class = if taken.contains("Namespace") { "Namespace.1" } else { "Namespace" };
        families.push(Family { class: class.into(), at: first.span, fields: vec![] });
    }
    let mut pass = Pass {
        lib: Imported::default(),
        diags,
        families,
        owner,
        partial,
        handlers: HashMap::default(),
        mixed: HashSet::default(),
        silent: HashSet::default(),
        program: program.to_string(),
    };
    pass.lib.modules.clone_from(&lib.modules);
    pass.lib.names.clone_from(&lib.names);
    let before = pass.diags.len();
    // The functions given to each field: whether they return something, and the first one that does.
    let mut returning: HashMap<(usize, Name), (bool, Option<Expr>)> = HashMap::default();
    for span in lost {
        pass.error(
            span,
            "the compiler does not see which parser this is",
            "kompilator tidak melihat parser mana yang dimaksud",
            ("call it in the file that creates the `ArgumentParser`", "panggil di berkas yang membuat `ArgumentParser`"),
        );
    }
    for (e, _) in &calls {
        let Some(&i) = pass.owner.get(&e.span) else { continue };
        let ExprKind::Call { callee, args } = &e.kind else { continue };
        let ExprKind::Attr { name: what, .. } = &callee.kind else { continue };
        let partial = pass.partial.contains(&e.span);
        match &*what.name {
            "add_argument" => {
                let Some(a) = pass.argument(e) else { continue };
                if !matches!(a.kind, Kind::Help | Kind::Version) {
                    pass.add(i, Field { dest: a.dest, base: a.base, depth: a.depth, optional: a.optional, partial, span: a.span });
                }
            }
            "add_subparsers" => {
                if let Some(d) = get(args, "dest").and_then(text_of) {
                    let required = matches!(get(args, "required").map(|r| &r.kind), Some(ExprKind::Bool(true)));
                    pass.add(i, Field { dest: d, base: plain("str"), depth: 0, optional: !required, partial, span: e.span });
                }
            }
            _ => {
                for a in args {
                    let Some(n) = &a.name else { continue };
                    let mut value = a.value.clone();
                    pass.handler_lambda(&mut value, i);
                    let class = pass.families[i].class.clone();
                    let base = match &value.kind {
                        ExprKind::Name(f) | ExprKind::Attr { name: Ident { name: f, .. }, .. } => match funcs.get(f).map(|f| &f[..]) {
                            Some([def]) => {
                                pass.handlers.insert(f.clone(), i);
                                let slot = returning.entry((i, n.name.clone())).or_default();
                                if returns_nothing(def) {
                                    pass.silent.insert(f.clone());
                                    slot.0 = true;
                                } else if slot.1.is_none() {
                                    slot.1 = Some(value.clone());
                                }
                                handler_type(def, &class, a.value.span).map_or(Base::Like(value), Base::Func)
                            }
                            _ => Base::Like(value),
                        },
                        _ => match literal(&value) {
                            Base::Unknown if is_none(&value) => Base::Unknown,
                            Base::Unknown => Base::Like(value),
                            b => b,
                        },
                    };
                    let optional = is_none(&a.value);
                    // A default for an argument keeps the type of the argument.
                    if let Some(f) = pass.families[i].fields.iter_mut().find(|f| f.dest == n.name && !matches!(f.base, Base::Unknown | Base::Func(_) | Base::Like(_))) {
                        f.optional &= optional;
                        continue;
                    }
                    pass.add(i, Field { dest: n.name.clone(), base, depth: 0, optional, partial, span: a.value.span });
                }
            }
        }
    }
    for ((i, n), found) in returning {
        let (true, Some(value)) = found else { continue };
        if let Some(f) = pass.families[i].fields.iter_mut().find(|f| f.dest == n && matches!(f.base, Base::Func(_) | Base::Like(_))) {
            f.base = Base::Mixed(value);
            pass.mixed.insert((i, n));
        }
    }
    for e in &spaces {
        let ExprKind::Call { args, .. } = &e.kind else { continue };
        let has = |f: &Family, a: &Arg| f.fields.iter().any(|x| a.name.as_ref().is_some_and(|n| n.name == x.dest));
        let i = pass.families.iter().position(|f| args.iter().all(|a| has(f, a))).unwrap_or(0);
        pass.owner.insert(e.span, i);
        for a in args.iter().filter(|a| !has(&pass.families[i], a)).collect::<Vec<_>>() {
            let Some(n) = &a.name else { continue };
            let base = match literal(&a.value) {
                Base::Unknown if !is_none(&a.value) => Base::Like(a.value.clone()),
                b => b,
            };
            pass.add(i, Field { dest: n.name.clone(), base, depth: 0, optional: is_none(&a.value), partial: true, span: a.value.span });
        }
    }
    if pass.diags.len() > before {
        return;
    }
    let mut body = std::mem::take(&mut ast.body);
    pass.block(&mut body);
    // Not at the end, where `sys.exit(main())` may stand.
    ast.body = pass.families.iter().map(|f| stmt(StmtKind::Class(Rc::new(pass.class(f))), f.at)).collect();
    ast.body.append(&mut body);
    imported::add(ast, imports, "argparse", LIB, module, at);
}

fn returns_nothing(f: &FuncDef) -> bool {
    match &f.ret {
        Some(t) => matches!(&t.kind, TypeExprKind::Name { path, .. } if path.len() == 1 && matches!(&*path[0].name, "none" | "void" | "None" | "kosong")),
        None => !scan::returns_value(&f.body) && !scan::yields(&f.body),
    }
}

/// `fn(Namespace) -> R` if the definition tells what R is.
fn handler_type(f: &FuncDef, class: &Name, span: Span) -> Option<TypeExpr> {
    let own = f.params.iter().filter(|p| &*p.name.name != "self" && p.default.is_none()).count();
    if own != 1 || scan::yields(&f.body) {
        return None;
    }
    let ret = match &f.ret {
        Some(t) => Some(Box::new(t.clone())),
        None if scan::returns_value(&f.body) => return None,
        None => None,
    };
    let ret = ret.filter(|_| !returns_nothing(f));
    Some(TypeExpr { kind: TypeExprKind::Func { params: vec![named_type(class, span)], ret }, span })
}
