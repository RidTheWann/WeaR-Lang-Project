//! Types and members for the language server, as far as they are simple to know: annotations, values that are
//! written down, calls of functions with a known result, and the elements of what a loop goes through.

use crate::front::{self, DiskLoader};
use crate::names::{self, each_stmt, import_key, Decl, Index, Init, Owner, Use, What};
use crate::packages::lookup::Lookup;
use std::cell::{Cell, OnceCell};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use wear_sema::{module_files, normalize, std_module_names, std_source, Home, Loader};
use wear_syntax::ast::*;
use wear_syntax::source::SourceMap;

pub struct File {
    pub path: PathBuf,
    /// Name of a module of the standard library, `os.path`.
    pub std: Option<String>,
    pub text: String,
    module: Module,
    /// Parts of it may be missing in `module`.
    pub broken: bool,
}

impl File {
    fn new(path: PathBuf, std: Option<String>, text: &str, dialect: Option<&str>) -> File {
        let mut map = SourceMap::new();
        let id = map.add("", text);
        let (module, diags) = front::parse(&map, id, dialect);
        let broken = diags.iter().any(|d| d.is_error());
        File { path, std, text: std::mem::take(&mut map.files[0].text).into_owned(), module, broken }
    }
}

/// Modules of the standard library, which never change.
#[derive(Default)]
pub struct Library(HashMap<String, Rc<File>>);

impl Library {
    /// `name` is `os/path` for `os.path`.
    fn get(&mut self, name: &str) -> Option<Rc<File>> {
        if let Some(file) = self.0.get(name) {
            return Some(file.clone());
        }
        let file = Rc::new(File::new(PathBuf::new(), Some(name.replace('/', ".")), std_source(name)?, None));
        self.0.insert(name.to_string(), file.clone());
        Some(file)
    }
}

pub const MAIN: usize = 0;
const PRELUDE: usize = 1;

/// Steps for one question: `a = b` and `b = a` must not go round for ever.
const FUEL: u32 = 5000;

/// The open file, the prelude and everything they import.
pub struct Files {
    pub list: Vec<Rc<File>>,
    /// What an import in a file leads to.
    imports: HashMap<(usize, String), usize>,
}

impl Files {
    pub fn load(path: &Path, text: &str, dialect: Option<&str>, loader: &DiskLoader, library: &mut Library) -> Files {
        let main = Rc::new(File::new(path.to_path_buf(), None, text, dialect));
        let mut files = Files { list: vec![main], imports: HashMap::new() };
        files.list.extend(library.get("prelude"));
        let mut at = 0;
        while at < files.list.len() {
            let file = files.list[at].clone();
            each_stmt(&file.module.body, &mut |s| match &s.kind {
                StmtKind::Import(import) => files.follow(at, import, dialect, loader, library),
                StmtKind::Func(f) => each_stmt(&f.body, &mut |s| {
                    if let StmtKind::Import(import) = &s.kind {
                        files.follow(at, import, dialect, loader, library);
                    }
                }),
                _ => {}
            });
            at += 1;
        }
        files
    }

    /// The number of the first of these files that exists and is not `other_than`.
    fn first_of(&mut self, paths: &[String], other_than: Option<usize>, dialect: Option<&str>, loader: &DiskLoader) -> Option<usize> {
        for name in paths {
            let path = PathBuf::from(name);
            let Some(text) = loader.load(name) else { continue };
            let full = path.canonicalize().unwrap_or_else(|_| path.clone());
            let same = |f: &Rc<File>| f.std.is_none() && f.path.canonicalize().is_ok_and(|p| p == full);
            let known = self.list.iter().position(same);
            if known.is_some() && known == other_than {
                continue;
            }
            if known.is_none() {
                // The option is not for packages, see `wear_sema::modules`.
                let dialect = dialect.filter(|_| !matches!(loader.home(name), Home::Package(_)));
                self.list.push(Rc::new(File::new(path, None, &text, dialect)));
            }
            return Some(known.unwrap_or(self.list.len() - 1));
        }
        None
    }

    fn follow(&mut self, from: usize, import: &Import, dialect: Option<&str>, loader: &DiskLoader, library: &mut Library) {
        let key = import_key(import);
        if self.imports.contains_key(&(from, key.clone())) {
            return;
        }
        let relative = match import {
            Import::File { path, .. } => path.clone(),
            _ => key.replace('.', "/"),
        };
        if self.list[from].std.is_none() {
            let folder = |i: usize| self.list[i].path.parent().unwrap_or(Path::new("")).to_path_buf();
            let (own, packages) = if matches!(import, Import::File { .. }) {
                ([from, MAIN].map(|i| folder(i).join(&relative).to_string_lossy().into_owned()).to_vec(), vec![])
            } else {
                let file = normalize(&self.list[from].path.to_string_lossy());
                let root = normalize(&folder(MAIN).join("x").to_string_lossy());
                module_files(loader, &file, root.trim_end_matches('x'), &relative)
            };
            // The file `re.wr` that says `import re` means the standard module.
            let is_std = std_source(&relative).is_some();
            if let Some(at) = self.first_of(&own, is_std.then_some(from), dialect, loader) {
                self.imports.insert((from, key), at);
                return;
            }
            // A standard module comes before a package.
            let packages = if is_std { vec![] } else { packages };
            if let Some(at) = self.first_of(&packages, None, dialect, loader) {
                // `import colors.codes` makes `colors` known as well.
                if let Some((name, _)) = relative.split_once('/') {
                    let files = loader.package(name).map(|dir| ["mod.wr", "main.wr"].map(|f| format!("{dir}{f}")));
                    if let Some(at) = files.and_then(|f| self.first_of(&f, None, dialect, loader)) {
                        self.imports.entry((from, name.to_string())).or_insert(at);
                    }
                }
                self.imports.insert((from, key), at);
                return;
            }
        }
        // `import os.path` makes `os` known as well.
        let ends = relative.match_indices('/').map(|(i, _)| i).chain([relative.len()]);
        for part in ends.map(|end| &relative[..end]) {
            let Some(file) = library.get(part) else { continue };
            let at = self.list.iter().position(|f| f.std == file.std).unwrap_or(self.list.len());
            if at == self.list.len() {
                self.list.push(file);
            }
            self.imports.entry((from, part.replace('/', "."))).or_insert(at);
        }
    }
}

// --------------------------------------------------------------------- types

#[derive(Clone, Debug)]
pub enum Ty<'a> {
    /// A file, and the start of the dotted names that go on in others: `pkg` of `import pkg.util`.
    Module(Option<usize>, Option<(usize, String)>),
    /// A value of the type. The arguments are the ones in `list[int]`; `None` is an unknown one.
    Of(Type<'a>, Args<'a>),
    /// The type itself.
    Itself(Type<'a>, Args<'a>),
    Tuple(Args<'a>),
}

type Args<'a> = Vec<Option<Ty<'a>>>;

#[derive(Clone, Copy, Debug)]
pub struct Type<'a> {
    pub file: usize,
    pub name: &'a str,
    form: Form<'a>,
}

#[derive(Clone, Copy, Debug)]
enum Form<'a> {
    Class(&'a ClassDef),
    Enum(&'a EnumDef),
    /// Part of the compiler; the prelude extends it.
    Builtin,
}

impl PartialEq for Type<'_> {
    fn eq(&self, other: &Self) -> bool {
        (self.file, self.name) == (other.file, other.name)
    }
}

/// What the generic names stand for.
type Env<'a> = Vec<(&'a str, Option<Ty<'a>>)>;

/// A declaration, and for members what is known about their type.
#[derive(Clone, Debug)]
pub struct Found<'a> {
    pub file: usize,
    pub decl: Decl<'a>,
    /// The type that has this member.
    pub owner: Option<Type<'a>>,
    env: Env<'a>,
}

impl<'a> Found<'a> {
    fn new(file: usize, decl: Decl<'a>) -> Found<'a> {
        Found { file, decl, owner: None, env: vec![] }
    }
}

pub struct World<'a> {
    files: &'a Files,
    indexes: Vec<OnceCell<Index<'a>>>,
    /// Steps left.
    fuel: Cell<u32>,
}

/// An expression with the file it stands in.
type At<'a> = (usize, &'a Expr);

impl<'a> World<'a> {
    pub fn new(files: &'a Files) -> World<'a> {
        World { files, indexes: files.list.iter().map(|_| OnceCell::new()).collect(), fuel: Cell::new(0) }
    }

    pub fn file(&self, i: usize) -> &'a File {
        &self.files.list[i]
    }

    fn index(&self, i: usize) -> &Index<'a> {
        self.indexes[i].get_or_init(|| Index::new(&self.file(i).module, &self.file(i).text))
    }

    /// What stands at `offset` of the open file. An empty list: the server does not know.
    pub fn at(&self, offset: usize) -> Option<(Use<'a>, Vec<Found<'a>>)> {
        self.fuel.set(FUEL);
        let (span, role) = self.index(MAIN).use_at(offset)?;
        // The cursor can stand behind the name, where another scope begins.
        let offset = span.lo as usize;
        let mut found = match &role {
            Use::Here(decl) => match decl.what {
                What::From(..) | What::Module { .. } => self.follow(Found::new(MAIN, decl.clone())),
                _ => vec![Found::new(MAIN, decl.clone())],
            },
            Use::Name(name) => self.resolve(MAIN, name, offset),
            Use::Member(obj, name) => self.ty((MAIN, obj)).map_or(vec![], |t| self.member(&t, name)),
            Use::Keyword(callee, name) => self.keyword(callee, name),
            Use::Path(path, i) => self.path(MAIN, &path[..=*i], offset),
            Use::Import(..) => vec![],
            Use::Imported(path, name) => self.imported(MAIN, path, name),
        };
        if let (true, Use::Name(name) | Use::Here(Decl { name, .. })) = (found.is_empty(), &role) {
            found.extend(self.variant(name));
        }
        if let (true, Use::Path([name], _)) = (found.is_empty(), &role) {
            found.extend(self.variant(&name.name));
        }
        Some((role, found))
    }

    /// The file that an import of the open file leads to.
    pub fn module(&self, path: &[Ident]) -> Option<usize> {
        self.files.imports.get(&(MAIN, names::dotted(path))).copied()
    }

    /// The type of `obj` in `obj.name` at `offset`.
    pub fn owner_at(&self, offset: usize) -> Option<Ty<'a>> {
        self.fuel.set(FUEL);
        let (span, role) = self.index(MAIN).use_at(offset)?;
        match role {
            Use::Member(obj, _) => self.ty((MAIN, obj)),
            Use::Path(path, i) if i > 0 => self.type_of(self.path(MAIN, &path[..i], span.lo as usize).first()?),
            Use::Imported(path, _) => Some(Ty::Module(self.module(path), None)),
            _ => None,
        }
    }

    /// `case Circle(r):` for the only enum with a `Circle`.
    fn variant(&self, name: &str) -> Option<Found<'a>> {
        self.only_member(name).filter(|f| matches!(f.decl.what, What::Variant))
    }

    /// Names that need no dot at `offset`, without the ones of the prelude.
    pub fn visible(&self, offset: usize) -> Vec<Found<'a>> {
        let index = self.index(MAIN);
        let mut out: Vec<Found> = index.visible(offset).into_iter().map(|d| Found::new(MAIN, d)).collect();
        for key in &index.stars {
            if let Some(&m) = self.files.imports.get(&(MAIN, key.clone())) {
                out.extend(self.exports(m));
            }
        }
        // The parser adds names of its own. Named test blocks are not callable functions.
        out.retain(|f| !f.decl.name.starts_with(TEST) && (f.decl.name == self.written(f) || !f.decl.name.starts_with("__")));
        out
    }

    /// The name as it stands in the file; in another dialect it is not the one in the syntax tree.
    pub fn written(&self, f: &Found<'a>) -> &'a str {
        self.file(f.file).text.get(f.decl.at.lo as usize..f.decl.at.hi as usize).unwrap_or(f.decl.name)
    }

    /// The names that a module offers.
    fn exports(&self, m: usize) -> Vec<Found<'a>> {
        let public = |d: &&Decl| {
            let own = !matches!(d.what, What::Module { .. } | What::From(..)) || self.file(m).std.is_some();
            own && !d.name.starts_with('_') && !d.name.starts_with(TEST)
        };
        self.index(m).top().iter().filter(public).map(|d| Found::new(m, d.clone())).collect()
    }

    // ------------------------------------------------------------------ names

    fn resolve(&self, file: usize, name: &str, offset: usize) -> Vec<Found<'a>> {
        let index = self.index(file);
        let found = index.resolve(name, offset);
        if !found.is_empty() {
            return found.into_iter().flat_map(|d| self.follow(Found::new(file, d))).collect();
        }
        for key in &index.stars {
            let from = self.files.imports.get(&(file, key.clone())).map_or(vec![], |&m| self.top(m, name));
            if !from.is_empty() && !name.starts_with('_') {
                return from;
            }
        }
        if file == PRELUDE { vec![] } else { self.top(PRELUDE, name) }
    }

    /// A name at the top level of a file.
    fn top(&self, file: usize, name: &str) -> Vec<Found<'a>> {
        let found = self.index(file).top().iter().filter(|d| d.name == name);
        let found: Vec<Found> = found.map(|d| Found::new(file, d.clone())).collect();
        found.into_iter().flat_map(|f| self.follow(f)).collect()
    }

    /// Goes through `from m import name` and `alias a = b` to the declaration.
    fn follow(&self, f: Found<'a>) -> Vec<Found<'a>> {
        if !self.burn() {
            return vec![];
        }
        let found = match f.decl.what {
            What::From(path, name) => self.imported(f.file, path, name),
            What::Alias(name) => self.top(f.file, name),
            _ => return vec![f],
        };
        // The compiler itself has the function, or the module is missing.
        if found.is_empty() { vec![f] } else { found }
    }

    fn imported(&self, file: usize, path: &[Ident], name: &str) -> Vec<Found<'a>> {
        self.files.imports.get(&(file, names::dotted(path))).map_or(vec![], |&m| self.top(m, name))
    }

    /// A dotted name in a type or a pattern.
    fn path(&self, file: usize, path: &[Ident], offset: usize) -> Vec<Found<'a>> {
        let Some((first, rest)) = path.split_first() else { return vec![] };
        let mut found = self.resolve(file, &first.name, offset);
        for part in rest {
            let ty = found.first().and_then(|f| self.type_of(f));
            found = ty.map_or(vec![], |t| self.member(&t, &part.name));
        }
        found
    }

    /// The parameter or field that `name=` gives a value.
    fn keyword(&self, callee: &'a Expr, name: &str) -> Vec<Found<'a>> {
        let param = |f: &Found<'a>, params: &'a [Param]| {
            let p = params.iter().find(|p| &*p.name.name == name)?;
            self.index(f.file).resolve(name, p.name.span.lo as usize).pop().map(|d| Found::new(f.file, d))
        };
        for f in self.callees((MAIN, callee)) {
            let found = match f.decl.what {
                What::Func(d) => param(&f, &d.params),
                What::Extern(d) => param(&f, &d.params),
                What::Class(_) => {
                    let Some(ty) = self.type_of(&f) else { continue };
                    let init = self.member(&ty, "__init__").into_iter().next();
                    let from_init = init.and_then(|i| if let What::Func(d) = i.decl.what { param(&i, &d.params) } else { None });
                    from_init.or_else(|| self.member(&ty, name).pop())
                }
                _ => None,
            };
            if let Some(found) = found {
                return vec![found];
            }
        }
        vec![]
    }

    // ---------------------------------------------------------------- members

    fn member(&self, ty: &Ty<'a>, name: &str) -> Vec<Found<'a>> {
        if let Ty::Module(file, start) = ty {
            if let Some((from, start)) = start {
                // `pkg.util` after `import pkg.util`
                let found = self.submodules(*from, start).into_iter().find(|f| f.decl.name == name);
                if found.is_some() {
                    return found.into_iter().collect();
                }
            }
            let Some(m) = *file else { return vec![] };
            let mut found = self.top(m, name);
            if found.is_empty() {
                found.extend(self.own_submodules(m).into_iter().find(|f| f.decl.name == name));
            }
            return found;
        }
        let mut found = self.members(ty);
        found.retain(|f| f.decl.name == name);
        // A method of a base class with the same name is another one.
        if let Some(first) = found.first().map(|f| (f.file, f.owner)) {
            found.retain(|f| (f.file, f.owner) == first);
        }
        found
    }

    /// The modules `start.x` that the imports of a file name.
    fn submodules(&self, file: usize, start: &str) -> Vec<Found<'a>> {
        let next = start.split('.').count();
        let of = |d: &Decl<'a>| {
            let What::Module { path, .. } = d.what else { return None };
            let part = path.get(next).filter(|_| names::dotted(&path[..next]) == start)?;
            let what = What::Module { path, shown: next + 1 };
            Some(Found::new(file, Decl { name: &part.name, at: part.span, what, ..d.clone() }))
        };
        self.index(file).top().iter().filter_map(of).collect()
    }

    /// `os.path`, which `os` imports itself.
    fn own_submodules(&self, m: usize) -> Vec<Found<'a>> {
        self.file(m).std.as_ref().map_or(vec![], |name| self.submodules(m, name))
    }

    /// Everything that can stand behind the dot. The nearest class comes first.
    pub fn members(&self, ty: &Ty<'a>) -> Vec<Found<'a>> {
        match ty {
            Ty::Module(file, start) => {
                let mut out = file.map_or(vec![], |m| self.exports(m));
                out.extend(file.iter().flat_map(|m| self.own_submodules(*m)));
                out.extend(start.iter().flat_map(|(from, start)| self.submodules(*from, start)));
                out
            }
            Ty::Of(t, args) | Ty::Itself(t, args) => self.members_of(*t, args, 0),
            Ty::Tuple(_) => vec![],
        }
    }

    fn members_of(&self, t: Type<'a>, args: &Args<'a>, depth: usize) -> Vec<Found<'a>> {
        let (generics, decls, bases) = match t.form {
            Form::Class(c) => {
                let methods = c.methods.iter().map(|m| names::method(m));
                (&c.generics[..], names::own_values(c).into_iter().chain(methods).collect(), c.bases().collect())
            }
            Form::Enum(e) => {
                let methods = e.methods.iter().map(|m| names::method(m));
                (&e.generics[..], e.variants.iter().map(names::variant).chain(methods).collect::<Vec<_>>(), vec![])
            }
            Form::Builtin => (&[][..], vec![], vec![]),
        };
        let env: Env = generics.iter().zip(args.iter().cloned().chain(std::iter::repeat(None))).map(|(g, a)| (&*g.name, a)).collect();
        let has = |decl| Found { file: t.file, decl, owner: Some(t), env: env.clone() };
        let mut out: Vec<Found> = decls.into_iter().map(has).collect();
        out.extend(self.extensions(t, args));
        // A class that inherits from itself in two ways ends sooner.
        for (i, base) in bases.into_iter().enumerate().take_while(|_| depth < 20) {
            if let Some(Ty::Of(b, args)) = self.annotated(t.file, base, &env) {
                out.extend(self.members_of(b, &args, depth + 1 + 4 * i));
            }
        }
        out
    }

    /// Methods from `extend list[T]:`, in the prelude and in the files of the program.
    fn extensions(&self, t: Type<'a>, args: &Args<'a>) -> Vec<Found<'a>> {
        let mut out = vec![];
        for (i, file) in self.files.list.iter().enumerate() {
            if file.std.is_some() && i != PRELUDE {
                continue;
            }
            for s in &file.module.body {
                let StmtKind::Extend(e) = &s.kind else { continue };
                let TypeExprKind::Name { path, args: own } = &e.ty.kind else { continue };
                if path.last().is_none_or(|n| &*n.name != t.name) {
                    continue;
                }
                let Some(Ty::Of(which, given)) = self.annotated(i, &e.ty, &vec![]) else { continue };
                // `extend list[str]:` is not for a `list[int]`.
                let fits = given.iter().zip(args).all(|(g, a)| match (g, a) {
                    (Some(Ty::Of(g, _)), Some(Ty::Of(a, _))) => g == a,
                    (Some(_), Some(_)) => false,
                    _ => true,
                });
                if which != t || !fits {
                    continue;
                }
                let name = |e: &'a TypeExpr| match &e.kind {
                    TypeExprKind::Name { path, .. } => path.first().map(|p| &*p.name),
                    _ => None,
                };
                let env: Env = own.iter().zip(args).filter_map(|(o, a)| Some((name(o)?, a.clone()))).collect();
                out.extend(e.methods.iter().map(|m| Found { file: i, decl: names::method(m), owner: Some(t), env: env.clone() }));
            }
        }
        out
    }

    // ------------------------------------------------------------------ types

    fn burn(&self) -> bool {
        self.fuel.set(self.fuel.get().saturating_sub(1));
        self.fuel.get() > 0
    }

    /// A type of the prelude with one known argument or none.
    fn builtin(&self, name: &str, args: Args<'a>) -> Option<Ty<'a>> {
        for s in &self.file(PRELUDE).module.body {
            let (known, form) = match &s.kind {
                StmtKind::Class(c) => (&*c.name.name, Form::Class(c)),
                StmtKind::Extend(e) => match &e.ty.kind {
                    TypeExprKind::Name { path, .. } => (&*path[0].name, Form::Builtin),
                    _ => continue,
                },
                _ => continue,
            };
            if known == name {
                return Some(Ty::Of(Type { file: PRELUDE, name: known, form }, args));
            }
        }
        None
    }

    fn list(&self, element: Option<Ty<'a>>) -> Option<Ty<'a>> {
        self.builtin("list", vec![element])
    }

    /// The type that an annotation names.
    fn annotated(&self, file: usize, t: &'a TypeExpr, env: &Env<'a>) -> Option<Ty<'a>> {
        if !self.burn() {
            return None;
        }
        match &t.kind {
            // Most members of `T?` are wanted after a test for none.
            TypeExprKind::Optional(t) | TypeExprKind::Weak(t) => self.annotated(file, t, env),
            TypeExprKind::Tuple(items) => Some(Ty::Tuple(items.iter().map(|t| self.annotated(file, t, env)).collect())),
            TypeExprKind::Func { .. } => None,
            TypeExprKind::Name { path, args } => {
                let args = args.iter().map(|t| self.annotated(file, t, env)).collect();
                if let [name] = &path[..] {
                    if let Some((_, ty)) = env.iter().find(|e| *e.0 == *name.name) {
                        return ty.clone();
                    }
                }
                let found = self.path(file, path, t.span.lo as usize).into_iter().find_map(|f| match f.decl.what {
                    What::Class(_) | What::Enum(_) | What::TypeAlias(_) => self.type_of(&f),
                    // `daftar` leads to `list`, which is a function in the prelude.
                    What::Func(d) if f.file == PRELUDE => self.builtin(&d.name.name, vec![]),
                    _ => None,
                });
                match found.or_else(|| self.builtin(&path.last()?.name, vec![]))? {
                    Ty::Itself(t, own) | Ty::Of(t, own) => Some(Ty::Of(t, if own.is_empty() { args } else { own })),
                    other => Some(other),
                }
            }
        }
    }

    /// The type of the value that a name stands for.
    fn type_of(&self, f: &Found<'a>) -> Option<Ty<'a>> {
        if !self.burn() {
            return None;
        }
        let itself = |form| Some(Ty::Itself(Type { file: f.file, name: f.decl.name, form }, vec![]));
        let written = |t: &'a TypeExpr| self.annotated(f.file, t, &f.env);
        match &f.decl.what {
            What::Class(c) => itself(Form::Class(c)),
            What::Enum(e) => itself(Form::Enum(e)),
            What::TypeAlias(t) => match written(t)? {
                Ty::Of(t, args) => Some(Ty::Itself(t, args)),
                other => Some(other),
            },
            What::Param(p) => {
                let own = p.ty.as_ref().and_then(written).or_else(|| self.ty((f.file, p.default.as_ref()?)));
                if p.star {
                    self.list(own)
                } else if p.rest {
                    self.builtin("dict", vec![self.builtin("str", vec![]), own])
                } else {
                    own
                }
            }
            What::Own(owner, itself) => {
                let ty = match owner {
                    Owner::Class(c) => Ty::Of(Type { file: f.file, name: &c.name.name, form: Form::Class(c) }, vec![]),
                    Owner::Enum(e) => Ty::Of(Type { file: f.file, name: &e.name.name, form: Form::Enum(e) }, vec![]),
                    Owner::Extend(t) => written(t)?,
                };
                match ty {
                    Ty::Of(t, args) if *itself => Some(Ty::Itself(t, args)),
                    other => Some(other),
                }
            }
            What::Var { ty, init, .. } => match ty {
                Some(t) => written(t),
                None => self.init(f.file, init).map(|t| self.enum_member(f, t)),
            },
            What::Field { ty, default } => match ty {
                Some(t) => written(t),
                None => self.ty((f.file, (*default)?)).map(|t| self.enum_member(f, t)),
            },
            What::Variant => Some(Ty::Of(f.owner?, vec![])),
            What::Func(d) if d.decorators.iter().any(|d| d.path().ends_with("property")) => self.result(f, d),
            What::Module { path, shown } => {
                let name = names::dotted(&path[..*shown]);
                Some(Ty::Module(self.files.imports.get(&(f.file, name.clone())).copied(), Some((f.file, name))))
            }
            _ => None,
        }
    }

    /// `RED = 1` in `class Color(Enum):` is a `Color`.
    fn enum_member(&self, f: &Found<'a>, ty: Ty<'a>) -> Ty<'a> {
        let base = f.owner.and_then(|t| if let Form::Class(c) = t.form { c.base.as_ref() } else { None });
        let base = base.and_then(|b| if let TypeExprKind::Name { path, .. } = &b.kind { path.last() } else { None });
        match base {
            Some(b) if matches!(&*b.name, "Enum" | "IntEnum" | "StrEnum" | "Flag" | "IntFlag") => {
                f.owner.map_or(ty, |t| Ty::Of(t, vec![]))
            }
            _ => ty,
        }
    }

    fn init(&self, file: usize, init: &Init<'a>) -> Option<Ty<'a>> {
        match init {
            Init::Unknown => None,
            Init::Value(e) => self.ty((file, e)),
            Init::Element(e) => self.element(&self.ty((file, e))?),
            Init::Caught(t) => self.annotated(file, t, &vec![]),
            Init::Part(whole, i) => match self.init(file, whole)? {
                Ty::Tuple(parts) => parts.into_iter().nth(*i)?,
                other => self.element(&other),
            },
        }
    }

    /// What a loop over the value gives.
    fn element(&self, ty: &Ty<'a>) -> Option<Ty<'a>> {
        match ty {
            Ty::Tuple(parts) => parts.first()?.clone(),
            Ty::Of(t, args) if t.file == PRELUDE && matches!(t.name, "list" | "set" | "frozenset" | "iter" | "async_iter" | "dict") => args.first()?.clone(),
            Ty::Of(t, _) if t.file == PRELUDE && matches!(t.name, "str" | "File") => self.builtin("str", vec![]),
            Ty::Of(..) => {
                let method = self.member(ty, "__iter__").into_iter().next()?;
                self.element(&self.call(&method, &[], MAIN)?)
            }
            _ => None,
        }
    }

    fn ty(&self, (file, e): At<'a>) -> Option<Ty<'a>> {
        use ExprKind::*;
        if !self.burn() {
            return Option::None;
        }
        let of = |e: &'a Expr| self.ty((file, e));
        let simple = |name: &str| self.builtin(name, vec![]);
        match &e.kind {
            Int(_) => simple("int"),
            Float(_) => simple("float"),
            Str(_) | FString(_) => simple("str"),
            Bool(_) | Compare(..) | Not(_) => simple("bool"),
            Name(n) => self.type_of(self.resolve(file, n, e.span.lo as usize).first()?),
            List(items) => self.list(items.first().and_then(of)),
            Set(items) => self.builtin("set", vec![items.first().and_then(of)]),
            Dict(items) => {
                let first = items.iter().find_map(|(k, v)| Some((k.as_ref()?, v)));
                self.builtin("dict", vec![first.and_then(|f| of(f.0)), first.and_then(|f| of(f.1))])
            }
            Tuple(items) => Some(Ty::Tuple(items.iter().map(of).collect())),
            ListComp { elt, .. } => self.list(of(elt)),
            SetComp { elt, .. } => self.builtin("set", vec![of(elt)]),
            GenExp { elt, .. } => self.builtin("iter", vec![of(elt)]),
            DictComp { key, value, .. } => self.builtin("dict", vec![of(key), of(value)]),
            Unwrap(a) | Unary(_, a) | Walrus { value: a, .. } | Slice { obj: a, .. } => of(a),
            And(a, b) | Or(a, b) | Coalesce(a, b) => of(a).or_else(|| of(b)),
            Cond { then, other, .. } => of(then).or_else(|| of(other)),
            Binary(BinOp::Div, a, b) => match of(a) {
                // `folder / "name"` for paths
                Some(Ty::Of(t, args)) if t.file != PRELUDE => Some(Ty::Of(t, args)),
                Some(_) | Option::None => of(b).and(simple("float")),
            },
            Binary(_, a, b) => match (of(a), of(b)) {
                (Some(Ty::Of(a, _)), Some(b @ Ty::Of(t, _))) if a.name == "int" && t.name == "float" => Some(b),
                (a, b) => a.or(b),
            },
            Index { obj, index } => match of(obj)? {
                Ty::Tuple(parts) => match &index.kind {
                    Int(i) => parts.into_iter().nth(*i as usize)?,
                    _ => Option::None,
                },
                Ty::Of(t, args) if t.file == PRELUDE && t.name == "dict" => args.into_iter().nth(1)?,
                ty @ Ty::Of(t, _) if t.file == PRELUDE => self.element(&ty),
                ty => self.call(self.member(&ty, "__getitem__").first()?, &[], file),
            },
            Attr { obj, name, .. } => {
                let ty = of(obj)?;
                self.type_of(self.member(&ty, &name.name).first()?)
            }
            Call { callee, args } => self.called(file, callee, args),
            // `coroutine[T]`, `Task[T]`
            Await(a) => match of(a)? {
                Ty::Of(_, args) => args.into_iter().next()?,
                _ => Option::None,
            },
            AsyncIter(a) => of(a),
            Star(_) | Lambda { .. } | None => Option::None,
        }
    }

    fn callees(&self, (file, callee): At<'a>) -> Vec<Found<'a>> {
        match &callee.kind {
            ExprKind::Name(n) => self.resolve(file, n, callee.span.lo as usize),
            ExprKind::Attr { obj, name, .. } => self.ty((file, obj)).map_or(vec![], |t| self.member(&t, &name.name)),
            _ => vec![],
        }
    }

    fn called(&self, file: usize, callee: &'a Expr, args: &'a [Arg]) -> Option<Ty<'a>> {
        if let ExprKind::Attr { obj, name, .. } = &callee.kind {
            // The parser turns `with a as b:` into this call.
            let method = match &*name.name {
                "__enter" => "__enter__",
                "__aenter" => "__aenter__",
                _ => "",
            };
            if !method.is_empty() {
                let ty = self.ty((file, obj))?;
                let entered = self.member(&ty, method).first().and_then(|m| self.call(m, &[], file));
                return entered.or(Some(ty));
            }
        }
        let found = self.callees((file, callee));
        // Of functions with the same name the one that takes as many arguments.
        let takes = |f: &&Found| match f.decl.what {
            What::Func(d) => {
                let own = d.params.first().is_some_and(|p| &*p.name.name == "self") as usize;
                args.len() + own <= d.params.len() || d.params.iter().any(|p| p.star)
            }
            _ => true,
        };
        if let ExprKind::Name(name) = &callee.kind {
            if found.first().is_none_or(|f| f.file == PRELUDE) {
                if let Some(ty) = self.builtin_call((file, callee), name, args, found.first()) {
                    return Some(ty);
                }
            }
        }
        self.call(found.iter().find(takes).or(found.first())?, args, file)
    }

    /// The type of the result of a call with these arguments, which stand in `file`.
    fn call(&self, f: &Found<'a>, args: &'a [Arg], file: usize) -> Option<Ty<'a>> {
        match f.decl.what {
            What::Class(_) | What::Enum(_) | What::TypeAlias(_) => match self.type_of(f)? {
                Ty::Itself(t, args) => Some(Ty::Of(t, args)),
                _ => None,
            },
            What::Variant => self.type_of(f),
            What::Extern(d) => self.annotated(f.file, d.ret.as_ref()?, &f.env),
            What::Func(d) => {
                let params = d.params.iter().filter(|p| &*p.name.name != "self");
                let mut known = f.clone();
                for (p, a) in params.zip(args) {
                    if let (Some(t), None) = (&p.ty, &a.name) {
                        self.bind(t, &d.generics, self.ty((file, &a.value)), &mut known.env);
                    }
                }
                self.result(&known, d)
            }
            _ => None,
        }
    }

    /// Finds out what the generic names of a function stand for: `xs: list[T]` with a `list[int]`.
    fn bind(&self, t: &'a TypeExpr, generics: &'a [Ident], ty: Option<Ty<'a>>, env: &mut Env<'a>) {
        let Some(ty) = ty else { return };
        match (&t.kind, ty) {
            (TypeExprKind::Optional(t), ty) => self.bind(t, generics, Some(ty), env),
            (TypeExprKind::Name { path, args }, ty) if args.is_empty() => {
                if let Some(g) = generics.iter().find(|g| *g.name == *path[0].name) {
                    env.push((&g.name, Some(ty)));
                }
            }
            (TypeExprKind::Name { args, .. }, Ty::Of(_, given)) => {
                args.iter().zip(given).for_each(|(t, g)| self.bind(t, generics, g, env));
            }
            (TypeExprKind::Tuple(items), Ty::Tuple(given)) => {
                items.iter().zip(given).for_each(|(t, g)| self.bind(t, generics, g, env));
            }
            _ => {}
        }
    }

    /// The annotated result of a function, else the type of what it returns first.
    fn result(&self, f: &Found<'a>, d: &'a FuncDef) -> Option<Ty<'a>> {
        if d.is_async {
            let ty = self.returned(f, d);
            return match ty {
                Some(Ty::Of(t, args)) if t.name == "async_iter" => Some(Ty::Of(t, args)),
                ty => self.builtin("coroutine", vec![ty]),
            };
        }
        self.returned(f, d)
    }

    fn returned(&self, f: &Found<'a>, d: &'a FuncDef) -> Option<Ty<'a>> {
        if let Some(t) = &d.ret {
            return self.annotated(f.file, t, &f.env);
        }
        let mut values: Vec<&'a Expr> = vec![];
        let mut yields = false;
        each_stmt(&d.body, &mut |s| match &s.kind {
            StmtKind::Return(Some(e)) => values.push(e),
            StmtKind::Yield(_) | StmtKind::YieldFrom(_) => yields = true,
            _ => {}
        });
        if yields { None } else { values.into_iter().find_map(|e| self.ty((f.file, e))) }
    }

    /// Functions whose result depends on the arguments in a way that no annotation says.
    fn builtin_call(&self, (file, callee): At<'a>, name: &str, args: &'a [Arg], found: Option<&Found<'a>>) -> Option<Ty<'a>> {
        let name = found.map_or(name, |f| f.decl.name);
        let arg = |i: usize| self.ty((file, &args.get(i)?.value));
        let element = |i: usize| self.element(&arg(i)?);
        let iter = |t| self.builtin("iter", vec![t]);
        match name {
            "int" | "float" | "str" | "bool" => self.builtin(name, vec![]),
            "list" | "sorted" | "reversed" => self.list(element(0)),
            // `xs |> filter(f)`: what comes through a pipe stands in front.
            "filter" => self.list(element(args.first().is_none_or(|a| a.value.span.lo > callee.span.lo) as usize)),
            "set" | "frozenset" => self.builtin(name, vec![element(0)]),
            "range" => iter(self.builtin("int", vec![])),
            "enumerate" => iter(Some(Ty::Tuple(vec![self.builtin("int", vec![]), element(0)]))),
            "zip" => iter(Some(Ty::Tuple((0..args.len()).map(element).collect()))),
            "min" | "max" if args.len() == 1 => element(0),
            "min" | "max" | "abs" => arg(0),
            "sum" => element(0),
            "super" => {
                let own = self.index(file).resolve("self", callee.span.lo as usize).pop()?;
                let What::Own(Owner::Class(c), _) = own.what else { return None };
                self.annotated(file, c.base.as_ref()?, &vec![])
            }
            _ => None,
        }
    }

    /// `list[str]`, for people.
    pub fn show(&self, ty: &Ty) -> String {
        let all = |args: &Args| args.iter().map(|a| a.as_ref().map_or("?".to_string(), |t| self.show(t))).collect::<Vec<_>>().join(", ");
        match ty {
            Ty::Module(Some(m), _) => self.file(*m).std.clone().unwrap_or_else(|| self.file(*m).path.display().to_string()),
            Ty::Module(None, start) => start.as_ref().map_or(String::new(), |s| s.1.clone()),
            Ty::Of(t, args) | Ty::Itself(t, args) if args.iter().all(Option::is_none) => t.name.to_string(),
            Ty::Of(t, args) | Ty::Itself(t, args) => format!("{}[{}]", t.name, all(args)),
            Ty::Tuple(args) => format!("({})", all(args)),
        }
    }

    /// The type of the value of a variable, parameter or field, when nobody has written it down.
    pub fn inferred(&self, f: &Found<'a>) -> Option<Ty<'a>> {
        self.fuel.set(FUEL);
        match f.decl.what {
            What::Var { ty: None, .. } | What::Field { ty: None, .. } | What::Own(..) => self.type_of(f),
            What::Param(p) if p.ty.is_none() => self.type_of(f),
            _ => None,
        }
    }

    /// The only member called `name` of all classes in the files of the program: when the type of the object is not
    /// known, that is most likely the one that is meant.
    pub fn only_member(&self, name: &str) -> Option<Found<'a>> {
        let mut found = self.class_members();
        found.retain(|f| f.decl.name == name);
        found.dedup_by_key(|f| f.owner.map(|t| (t.file, t.name)));
        if found.len() == 1 { found.pop() } else { None }
    }

    /// The members of all classes in the files of the program.
    pub fn class_members(&self) -> Vec<Found<'a>> {
        self.fuel.set(FUEL);
        let own = (0..self.files.list.len()).filter(|i| self.file(*i).std.is_none());
        let types = own.flat_map(|i| self.index(i).top().iter().map(move |d| Found::new(i, d.clone())).collect::<Vec<_>>());
        let types = types.filter(|f| matches!(f.decl.what, What::Class(_) | What::Enum(_)));
        types.filter_map(|f| self.type_of(&f)).flat_map(|t| self.members(&t)).filter(|f| self.file(f.file).std.is_none()).collect()
    }
}

/// The modules that an `import` can name: the library, the packages and the files next to this one.
pub fn importable(path: &Path) -> Vec<String> {
    let mut out: Vec<String> = std_module_names().map(|m| m.replace('/', ".")).collect();
    out.extend(Lookup::new(path, None).names());
    let own = path.file_stem().map(|s| s.to_os_string());
    for entry in path.parent().and_then(|p| std::fs::read_dir(p).ok()).into_iter().flatten().flatten() {
        let file = entry.path();
        let is_module = file.extension().is_some_and(|e| e == "wr") || file.join("mod.wr").is_file();
        if is_module && file.file_stem() != own.as_deref() {
            out.extend(file.file_stem().and_then(|s| s.to_str()).map(String::from));
        }
    }
    out
}
