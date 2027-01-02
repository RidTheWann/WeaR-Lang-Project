//! `xs |> map(f)` is `map(f, xs)`: some functions of the library take a function first and then the values, and a pipe
//! puts its value behind that function.
//!
//! For the parser the value is always the first argument. It does not know what the name on the right side stands for: the
//! program may have a `filter` of its own, in a variable, a parameter or another file, or know `reduce` as `fold`.

use crate::decorate::{blocks_mut, exprs_mut, parts_mut};
use crate::modules::{ModId, Parsed};
use crate::scan::{self, Name};
use std::rc::Rc;
use wear_syntax::ast::*;
use wear_syntax::map::{HashMap, HashSet};
use wear_syntax::source::Span;

/// The functions that take a function first, by module.
const FUNCTION_FIRST: [(&str, &[&str]); 3] = [
    ("prelude", &["map", "filter"]),
    ("functools", &["reduce"]),
    ("itertools", &["takewhile", "dropwhile", "filterfalse", "starmap"]),
];

fn takes_function_first(module: &str, n: Name) -> bool {
    FUNCTION_FIRST.iter().any(|(m, names)| *m == module && names.contains(&&*n))
}

/// Puts the values of the pipes in a module in their places.
pub fn module(ast: &mut Module, mods: &[Parsed], all: &HashMap<Span, ModId>) {
    if ast.piped.is_empty() {
        return;
    }
    let piped = std::mem::take(&mut ast.piped).into_iter().collect();
    let imports = imports(&ast.body, all).map(|(i, m)| (i.clone(), m)).collect();
    let own = scan::plain_locals(&ast.body, &[], true).into_keys().collect();
    let mut pipes = Pipes { piped, library: Library { mods, all }, own, imports, around: vec![] };
    ast.body.iter().for_each(|s| pipes.own.extend(defined(s)));
    let mut globals = vec![];
    scan::declared_globals(&ast.body, &mut globals);
    pipes.own.extend(globals.into_iter().map(|g| g.name));
    ast.body.iter_mut().for_each(|s| pipes.stmt(s));
}

fn imports<'b>(body: &'b Block, all: &'b HashMap<Span, ModId>) -> impl Iterator<Item = (&'b Import, ModId)> + 'b {
    body.iter().filter_map(|s| if let StmtKind::Import(i) = &s.kind { Some((i, *all.get(&s.span)?)) } else { None })
}

/// The name that a statement at the top level declares.
fn defined(s: &Stmt) -> Option<Name> {
    Some(match &s.kind {
        StmtKind::Func(f) => f.name.name,
        StmtKind::Class(c) => c.name.name,
        StmtKind::Enum(e) => e.name.name,
        StmtKind::Extern(e) => e.name.name,
        StmtKind::TypeAlias { name, .. } => name.name,
        _ => return None,
    })
}

/// What a name stands for, as far as it matters here.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum What {
    FunctionFirst,
    Module(ModId),
    Other,
}

/// The modules that are loaded.
#[derive(Clone, Copy)]
struct Library<'a> {
    mods: &'a [Parsed],
    /// The module behind every import statement.
    all: &'a HashMap<Span, ModId>,
}

/// More modules than that do not pass a name on.
const DEEPEST: usize = 20;

impl Library<'_> {
    /// What `n` is in the module `m`. None: there is no such name.
    fn name_in(&self, m: ModId, n: Name, depth: usize) -> Option<What> {
        let Parsed { ast, name, is_std, .. } = &self.mods[m.0 as usize];
        if *is_std && takes_function_first(name, n) {
            return Some(What::FunctionFirst);
        }
        if let Some(target) = ast.body.iter().find_map(|s| match &s.kind {
            StmtKind::Alias { name, target } if name.name == n && target.name != n => Some(target.name),
            _ => None,
        }) {
            return if depth < DEEPEST { self.name_in(m, target, depth + 1) } else { None };
        }
        if ast.body.iter().any(|s| defined(s) == Some(n)) || scan::plain_locals(&ast.body, &[], true).contains_key(&n) {
            return Some(What::Other);
        }
        self.imported(imports(&ast.body, self.all), n, depth)
    }

    /// What `n` is in a module with these imports that does not define it itself.
    fn imported<'i>(&self, imports: impl Iterator<Item = (&'i Import, ModId)>, n: Name, depth: usize) -> Option<What> {
        if depth > DEEPEST {
            return None;
        }
        let found = imports.filter_map(|(i, m)| match i {
            Import::Module { alias: Some(a), .. } => (a.name == n).then_some(What::Module(m)),
            Import::Module { path, alias: None } => matches!(&path[..], [p] if p.name == n).then_some(What::Module(m)),
            Import::File { .. } if n.starts_with('_') => None,
            Import::File { .. } => self.name_in(m, n, depth + 1),
            // Names that the other module has imported itself are not among them, but nobody notices here.
            Import::From { names, .. } if names.is_empty() => self.name_in(m, n, depth + 1),
            Import::From { names, .. } => {
                let (name, _) = names.iter().find(|(name, alias)| alias.as_ref().unwrap_or(name).name == n)?;
                Some(self.name_in(m, name.name, depth + 1).unwrap_or(What::Other))
            }
        });
        found.last()
    }
}

struct Pipes<'a> {
    /// The callees whose first argument came through a pipe.
    piped: HashSet<Span>,
    library: Library<'a>,
    /// What the module defines at its top level.
    own: HashSet<Name>,
    imports: Vec<(Import, ModId)>,
    /// The names that functions and blocks around the current place define.
    around: Vec<Name>,
}

impl Pipes<'_> {
    fn means(&self, n: Name) -> What {
        if self.around.contains(&n) || self.own.contains(&n) {
            return What::Other;
        }
        let imported = self.library.imported(self.imports.iter().map(|(i, m)| (i, *m)), n, 0);
        imported.unwrap_or(if takes_function_first("prelude", n) { What::FunctionFirst } else { What::Other })
    }

    fn module_of(&self, e: &Expr) -> Option<ModId> {
        let found = match &e.kind {
            ExprKind::Name(n) => Some(self.means(*n)),
            ExprKind::Attr { obj, name, optional: false } => self.module_of(obj).and_then(|m| self.library.name_in(m, name.name, 0)),
            _ => return None,
        };
        if let Some(What::Module(m)) = found {
            return Some(m);
        }
        // `import tools.lists`
        let path = dotted(e)?;
        let is_it = |i: &Import| matches!(i, Import::Module { path: p, alias: None } if p.len() > 1 && p.iter().map(|n| n.name).eq(path.iter().copied()));
        self.imports.iter().find(|(i, _)| is_it(i) && !self.around.contains(&path[0])).map(|i| i.1)
    }

    fn is_function_first(&self, callee: &Expr) -> bool {
        match &callee.kind {
            ExprKind::Name(n) => self.means(*n) == What::FunctionFirst,
            ExprKind::Attr { obj, name, optional: false } => {
                self.module_of(obj).is_some_and(|m| self.library.name_in(m, name.name, 0) == Some(What::FunctionFirst))
            }
            _ => false,
        }
    }

    /// Runs `f`; names that it adds are gone again behind it.
    fn inside(&mut self, f: impl FnOnce(&mut Self)) {
        let outer = self.around.len();
        f(self);
        self.around.truncate(outer);
    }

    fn target(&mut self, t: &Expr) {
        scan::each_target(t, &mut |n, _| self.around.push(n));
    }

    fn block(&mut self, b: &mut Block) {
        self.inside(|p| {
            p.around.extend(b.iter().filter_map(defined));
            b.iter_mut().for_each(|s| p.stmt(s));
        });
    }

    fn function(&mut self, f: &mut Rc<FuncDef>) {
        let f = Rc::make_mut(f);
        f.decorators.iter_mut().for_each(|d| self.expr(&mut d.expr));
        self.code(&mut f.params, &mut f.body);
    }

    fn code(&mut self, params: &mut [Param], body: &mut Block) {
        params.iter_mut().filter_map(|p| p.default.as_mut()).for_each(|d| self.expr(d));
        self.inside(|p| {
            p.around.extend(params.iter().map(|p| p.name.name));
            p.around.extend(scan::plain_locals(body, &[], false).into_keys());
            p.block(body);
        });
    }

    fn stmt(&mut self, s: &mut Stmt) {
        match &mut s.kind {
            StmtKind::Func(f) => self.function(f),
            StmtKind::Class(c) => {
                let c = Rc::make_mut(c);
                c.decorators.iter_mut().for_each(|d| self.expr(&mut d.expr));
                c.options.iter_mut().for_each(|a| self.expr(&mut a.value));
                self.inside(|p| {
                    p.around.extend(c.fields.iter().map(|f| f.name.name).chain(c.consts.iter().map(|c| c.0.name)));
                    c.fields.iter_mut().filter_map(|f| f.default.as_mut()).for_each(|d| p.expr(d));
                    c.consts.iter_mut().for_each(|c| p.expr(&mut c.2));
                });
                c.methods.iter_mut().for_each(|m| self.function(m));
            }
            StmtKind::Enum(e) => Rc::make_mut(e).methods.iter_mut().for_each(|m| self.function(m)),
            StmtKind::Extend(e) => Rc::make_mut(e).methods.iter_mut().for_each(|m| self.function(m)),
            StmtKind::Decl { target, value, .. } => {
                value.iter_mut().for_each(|v| self.expr(v));
                self.target(target);
                self.expr(target);
            }
            StmtKind::For { target, iter, body, orelse } => {
                self.expr(iter);
                self.inside(|p| {
                    p.target(target);
                    p.expr(target);
                    p.block(body);
                });
                orelse.iter_mut().for_each(|b| self.block(b));
            }
            StmtKind::Match { subject, arms } => {
                self.expr(subject);
                for a in arms {
                    self.inside(|p| {
                        a.patterns.iter().for_each(|x| scan::pattern_names(x, &mut p.around));
                        a.guard.iter_mut().for_each(|g| p.expr(g));
                        p.block(&mut a.body);
                    });
                }
            }
            StmtKind::Try { body, handlers, orelse, finally } => {
                self.block(body);
                for h in handlers {
                    self.inside(|p| {
                        p.around.extend(h.name.iter().map(|n| n.name));
                        p.block(&mut h.body);
                    });
                }
                orelse.iter_mut().chain(finally).for_each(|b| self.block(b));
            }
            _ => {
                exprs_mut(s, &mut |e| self.expr(e));
                blocks_mut(s, &mut |b| self.block(b));
            }
        }
    }

    fn clauses(&mut self, clauses: &mut [CompClause], parts: [Option<&mut Expr>; 2]) {
        self.inside(|p| {
            for c in clauses {
                match c {
                    CompClause::For { target, iter } => {
                        p.expr(iter);
                        p.target(target);
                    }
                    CompClause::If(c) => p.expr(c),
                }
            }
            parts.into_iter().flatten().for_each(|e| p.expr(e));
        });
    }

    fn expr(&mut self, e: &mut Expr) {
        match &mut e.kind {
            ExprKind::Lambda { params, body: LambdaBody::Block(b) } => self.code(params, Rc::make_mut(b)),
            ExprKind::Lambda { params, body: LambdaBody::Expr(body) } => {
                params.iter_mut().filter_map(|p| p.default.as_mut()).for_each(|d| self.expr(d));
                self.inside(|p| {
                    p.around.extend(params.iter().map(|p| p.name.name));
                    p.expr(body);
                });
            }
            ExprKind::ListComp { elt, clauses } | ExprKind::SetComp { elt, clauses } | ExprKind::GenExp { elt, clauses } => {
                self.clauses(clauses, [Some(&mut **elt), None]);
            }
            ExprKind::DictComp { key, value, clauses } => self.clauses(clauses, [Some(&mut **key), Some(&mut **value)]),
            _ => {
                if let ExprKind::Call { callee, args } = &mut e.kind {
                    if args.len() > 1 && self.piped.contains(&callee.span) && self.is_function_first(callee) {
                        args.swap(0, 1);
                    }
                }
                parts_mut(e, &mut |x| self.expr(x));
            }
        }
    }
}

/// `a.b.c`
fn dotted(e: &Expr) -> Option<Vec<Name>> {
    match &e.kind {
        ExprKind::Name(n) => Some(vec![*n]),
        ExprKind::Attr { obj, name, optional: false } => {
            let mut path = dotted(obj)?;
            path.push(name.name);
            Some(path)
        }
        _ => None,
    }
}
