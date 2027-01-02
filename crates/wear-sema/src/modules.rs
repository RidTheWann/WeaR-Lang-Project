//! Loading of source files: imports, search paths, cycles, the embedded standard library.

use crate::letters::Letters;
use crate::{decorate, Home, Loader, Options};
use wear_syntax::map::HashMap;
use std::rc::Rc;
use wear_syntax::ast::{Block, Expr, ExprKind, FieldDef, Ident, Import, Module, Stmt, StmtKind, TypeExpr, TypeExprKind};
use wear_syntax::diag::Diag;
use wear_syntax::dialect::Dialect;
use wear_syntax::lexer::Lexed;
use wear_syntax::pack::Packed;
use wear_syntax::scan::{Facts, EXITS};
use wear_syntax::source::{FileId, SourceMap, Span};
use wear_syntax::{dialect_of, parse_read, ParseOptions};

/// Index into [`Loaded::mods`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ModId(pub u32);

pub const PRELUDE: ModId = ModId(0);

/// The error behind an error: `raise A from b`.
pub const CAUSE: &str = "__cause__";

// The standard library, `prelude` first. The build script has parsed it.
include!(concat!(env!("OUT_DIR"), "/std.rs"));

/// Names of the importable standard modules. The ones with a `_` are only for other modules.
pub fn std_module_names() -> impl Iterator<Item = &'static str> {
    STD.iter().map(|m| m.name).filter(|m| *m != "prelude" && !m.starts_with('_'))
}

/// Source text of a standard module, `os/path` for `os.path`; also of the `prelude`.
pub fn std_source(name: &str) -> Option<&'static str> {
    packed(name).map(|m| m.text)
}

fn packed(name: &str) -> Option<&'static Packed> {
    STD.iter().find(|m| m.name == name)
}

pub struct Parsed {
    pub ast: Module,
    /// Last component of the module path, used in generated names.
    pub name: String,
    pub is_std: bool,
    /// What is known about the code of a module of the library. There is no need to look at all its functions, then.
    pub facts: Option<Facts>,
    /// It may contain `A | B`.
    pub unions: bool,
    /// Literals, lists and the like may hold values of several types, as `Json`. Set when the first try shows
    /// that the module needs it, see [`mix`].
    pub mixes: bool,
    /// Its annotations say that they do.
    pub says_mixed: bool,
    pub inner_uses: Vec<crate::inner_classes::Use>,
}

/// `word` stands in the text, and not only as a part of another name.
fn has_word(text: &str, word: &str) -> bool {
    let inside = |c: Option<char>| c.is_some_and(|c| c.is_alphanumeric() || c == '_');
    text.match_indices(word).any(|(i, _)| !inside(text[..i].chars().next_back()) && !inside(text[i + word.len()..].chars().next()))
}

/// Which words a module says.
struct Says {
    letters: Letters,
    /// Keywords may stand there in the language of the file.
    dialect: Option<&'static Dialect>,
    /// It has a `|>`, and behind that no parenthesis follows a name: `x |> type`.
    pipes: bool,
}

impl Says {
    fn of(text: &str, options: &ParseOptions) -> Says {
        let letters = Letters::of(text);
        Says { pipes: letters.say(text, "|>"), letters, dialect: dialect_of(text, options) }
    }

    fn any(&self, text: &str, words: &[&str]) -> bool {
        let say = |w: &str| self.letters.say(text, w) || self.pipes && w.strip_suffix('(').is_some_and(|f| self.letters.say(text, f));
        words.iter().any(|w| say(w) || self.dialect.is_some_and(|d| d.spellings(w).iter().any(|w| say(w))))
    }
}

pub struct Loaded {
    /// Every module after the modules it imports; the prelude comes first.
    pub mods: Vec<Parsed>,
    /// Import statement (by position) to module.
    pub imports: HashMap<Span, ModId>,
    /// For `import os.path` the module `os`, which Python loads too.
    pub parents: HashMap<Span, ModId>,
    /// Names in `from pkg import part` that are files in the folder of the package.
    pub parts: Vec<Span>,
    /// Functions inside others may have lost their `**kwargs`, see `ParseOptions::keep_names`.
    pub drops_names: bool,
    /// The program cannot be right without them.
    pub misses_names: bool,
    /// The program calls the class of all errors `Exception`, as Python does, and not `Error`.
    pub says_exception: bool,
    pub std_modules: Vec<String>,
    /// `print` may have to write to an object.
    pub redirects: bool,
    /// `vars(x)` and the like, see `open_attrs.rs`
    pub reflects: bool,
    /// `asdict`, `fields` or `is_dataclass`, perhaps with a value of any kind
    pub unpacks: bool,
    /// `T` for the name of the parameter `kind: type[T]`
    pub classes: HashMap<Span, crate::scan::Name>,
    /// See [`crate::ClassSets`].
    pub class_sets: crate::ClassSets,
    pub main: ModId,
    /// The main file is not a program, but the module whose tests run.
    pub tested: bool,
    /// The files of the program if it is `tested`, for the conditions in the reports.
    pub texts: HashMap<FileId, String>,
    /// Every file could be parsed.
    pub syntax_ok: bool,
    /// Those of [`EXITS`] that some module names.
    pub exits: Vec<&'static str>,
    /// Methods of base classes that only their subclasses define.
    pub implied: std::cell::OnceCell<Vec<(crate::ty::DeclId, wear_syntax::ast::FuncDef)>>,
    /// `none`, the first value of a field that gets its own one later.
    pub nothing: std::cell::OnceCell<wear_syntax::ast::Expr>,
    /// The name of the argument `**d`.
    pub rest_name: wear_syntax::ast::Ident,
}

pub fn load(
    map: &mut SourceMap,
    main: FileId,
    read: Option<Lexed>,
    loader: &dyn Loader,
    options: &Options,
    keep_names: bool,
    sets: &crate::ClassSets,
    diags: &mut Vec<Diag>,
) -> Loaded {
    let mut l = ModuleLoader {
        map,
        read,
        loader,
        options,
        keep_names,
        diags,
        done: HashMap::default(),
        stack: vec![],
        entry: None,
        root: String::new(),
        hooks: vec![],
        letters: HashMap::default(),
        out: Loaded { class_sets: sets.clone(), ..Loaded::empty() },
    };
    l.std_module("prelude");
    let path = loader.tidy(normalize(&l.map.file(main).path));
    l.root = path.rfind('/').map_or(String::new(), |i| path[..=i].to_string());
    let main = l.module(main, path);
    l.out.main = main;
    if l.says(&["cache_info", "cache_clear", "cache_parameters"]) {
        l.out.mods.iter_mut().filter(|m| !m.is_std).for_each(|m| decorate::count_all(&mut m.ast.body));
    }
    if l.says(&[CAUSE]) {
        causes(&mut l.out);
    }
    let hooks = std::mem::take(&mut l.hooks);
    crate::attr_hooks::run(&mut l.out, hooks, l.diags);
    crate::attr_props::run(&mut l.out);
    crate::own_new::metaclasses(&mut l.out, l.diags);
    crate::own_new::run(&mut l.out);
    crate::class_vars::run(&mut l.out);
    crate::class_attrs::keep_places(&mut l.out);
    crate::gen_beside::run(&mut l.out);
    if l.out.reflects {
        crate::open_attrs::add(&mut l.out);
    }
    l.out
}

impl Loaded {
    fn empty() -> Loaded {
        Loaded {
            mods: vec![],
            imports: HashMap::default(),
            parents: HashMap::default(),
            parts: vec![],
            drops_names: false,
            misses_names: false,
            says_exception: false,
            std_modules: vec![],
            main: ModId(0),
            tested: false,
            texts: HashMap::default(),
            syntax_ok: true,
            redirects: false,
            reflects: false,
            unpacks: false,
            classes: HashMap::default(),
            class_sets: HashMap::default(),
            exits: vec![],
            implied: Default::default(),
            nothing: Default::default(),
            rest_name: Ident { name: "**".into(), span: Span::default() },
        }
    }
}

/// The program asks an error for its cause: every error gets a field for it.
fn causes(l: &mut Loaded) {
    let is_error = |s: &&mut Stmt| matches!(&s.kind, StmtKind::Class(c) if &*c.name.name == "Error");
    let Some(StmtKind::Class(c)) = l.mods[0].ast.body.iter_mut().find(is_error).map(|s| &mut s.kind) else { return };
    let at = c.name.span;
    let ty = TypeExpr { kind: TypeExprKind::Optional(Box::new(decorate::named_type("Error", at))), span: at };
    Rc::make_mut(c).fields.push(FieldDef { name: decorate::ident(CAUSE, at), ty: Some(ty), default: Some(Expr { kind: ExprKind::None, span: at }) });
}

/// Values of several types meet in the modules `which`, which do not import `json`: they may use its type `Json`.
/// Returns the place of the module `json` if it had to be loaded; the modules behind it have moved.
pub fn mix(l: &mut Loaded, which: &[ModId], map: &mut SourceMap, loader: &dyn Loader, options: &Options, diags: &mut Vec<Diag>) -> Option<usize> {
    for m in which {
        l.mods[m.0 as usize].mixes = true;
    }
    if l.mods.iter().any(|m| m.is_std && m.name == "json") {
        return None;
    }
    let mut own = ModuleLoader {
        map,
        read: None,
        loader,
        options,
        keep_names: false,
        diags,
        done: HashMap::default(),
        stack: vec![],
        entry: None,
        root: String::new(),
        hooks: vec![],
        letters: HashMap::default(),
        out: Loaded::empty(),
    };
    own.std_module("json")?;
    let json = own.out.mods.pop()?;
    // Behind the prelude: every module after those it uses.
    let at = 1;
    l.mods.insert(at, json);
    let moved = |m: &mut ModId| m.0 += (m.0 as usize >= at) as u32;
    l.imports.values_mut().chain(l.parents.values_mut()).for_each(moved);
    moved(&mut l.main);
    l.std_modules.push("json".to_string());
    Some(at)
}

struct ModuleLoader<'a> {
    hooks: Vec<crate::attr_hooks::Hook>,
    map: &'a mut SourceMap,
    /// The words of the main file, if somebody has read them already.
    read: Option<Lexed>,
    loader: &'a dyn Loader,
    options: &'a Options,
    keep_names: bool,
    diags: &'a mut Vec<Diag>,
    done: HashMap<String, ModId>,
    /// Paths of the modules being loaded, for cycle detection.
    stack: Vec<String>,
    /// The import of the main file that is being followed.
    entry: Option<Span>,
    /// Folder of the main file with the final slash.
    root: String,
    /// Of the files that are modules now.
    letters: HashMap<FileId, Letters>,
    out: Loaded,
}

impl ModuleLoader<'_> {
    /// One of the words stands in a file that does not belong to the library.
    fn says(&self, words: &[&str]) -> bool {
        self.map.files.iter().enumerate().filter(|f| !f.1.path.starts_with("<std>")).any(|(i, f)| {
            let letters = self.letters.get(&FileId(i as u32));
            words.iter().any(|w| letters.map_or_else(|| f.text.contains(w), |l| l.say(&f.text, w)))
        })
    }

    fn std_module(&mut self, name: &str) -> Option<ModId> {
        let key = format!("<std>/{name}.wr");
        if let Some(&m) = self.done.get(&key) {
            return Some(m);
        }
        let packed = packed(name)?;
        let file = self.map.add_static(key.clone(), packed.text);
        let (mut facts, mut body): (Facts, Block) = packed.read(file);
        if name != "prelude" {
            self.exits(facts.exits.iter().map(|i| EXITS[*i]));
        }
        self.stack.push(key.clone());
        for s in &body {
            if let StmtKind::Import(import) = &s.kind {
                if let Some(m) = self.import(import, s.span, &key, true) {
                    self.out.imports.insert(s.span, m);
                }
            }
        }
        self.stack.pop();
        if crate::typing::is_imported(&body) {
            crate::typing::run(&mut body, &self.out.mods, &self.out.imports, true, &mut self.out.classes);
            facts = Facts::of(&body, packed.text);
        }
        let short = name.rsplit('/').next().unwrap_or(name).to_string();
        let id = self.add(Parsed {
            ast: Module { file, body, piped: vec![] },
            name: short,
            is_std: true,
            facts: Some(facts),
            unions: false,
            mixes: false,
            says_mixed: false,
            inner_uses: vec![],
        });
        self.done.insert(key, id);
        if name != "prelude" {
            self.out.std_modules.push(name.to_string());
        }
        Some(id)
    }

    fn add(&mut self, m: Parsed) -> ModId {
        self.out.mods.push(m);
        ModId(self.out.mods.len() as u32 - 1)
    }

    /// A module names some of [`EXITS`].
    fn exits(&mut self, names: impl Iterator<Item = &'static str>) {
        for n in names {
            if !self.out.exits.contains(&n) {
                self.out.exits.push(n);
            }
        }
    }

    fn module(&mut self, file: FileId, path: String) -> ModId {
        self.stack.push(path.clone());
        // Options are for the files of the program: who wrote a package does not know them.
        let is_package = self.stack.len() > 1 && matches!(self.loader.home(&path), Home::Package(_));
        let options = ParseOptions {
            keep_names: self.keep_names,
            dialect: if is_package { None } else { self.options.dialect.clone() },
        };
        let (mut ast, diags) = parse_read(self.map, file, &options, self.read.take());
        if is_package {
            // Only the program itself decides what the host sees of it.
            for s in &mut ast.body {
                if let StmtKind::Func(f) = &mut s.kind {
                    if f.export {
                        std::rc::Rc::make_mut(f).export = false;
                    }
                }
            }
        }
        if ast.body.iter().any(|s| matches!(&s.kind, StmtKind::Class(c) if !c.decorators.is_empty())) {
            crate::added_methods::module(&mut ast.body);
        }
        if self.stack.len() > 1 || self.options.tests == crate::Tests::LeaveOut {
            crate::test_blocks::leave_out(&mut ast.body);
        } else if self.options.tests == crate::Tests::Check {
            crate::test_blocks::own_names(&mut ast.body);
        } else {
            crate::test_blocks::run(&mut ast.body);
            self.out.tested = true;
        }
        if self.options.tests == crate::Tests::Run {
            self.out.texts.insert(file, self.map.file(file).text.to_string());
        }
        let says = Says::of(&self.map.file(file).text, &options);
        let has = |words: &[&str]| says.any(&self.map.file(file).text, words);
        let inner_uses = crate::inner_classes::module(&mut ast.body, self.diags);
        if has(&["yield", "hasilkan"]) {
            crate::sends::module(&mut ast.body, self.diags);
        }
        if has(&["= lambda", "=lambda"]) {
            crate::named_lambdas::module(&mut ast.body);
        }
        if has(&["*"]) {
            crate::star_lambdas::module(&mut ast.body);
        }
        if has(&["(dict", "(list", "(Dict", "(List", "(kamus", "(daftar"]) {
            crate::containers::module(&mut ast.body);
        }
        if has(&["except", "isinstance", "tangkap", "issubclass", "type("]) {
            crate::kinds::module(&mut ast.body);
        }
        if has(&["map("]) && !crate::kinds::defines(&ast.body, "map") {
            crate::star_args::map_rows(&mut ast.body);
        }
        if has(&[".format,", ".format)", ".format\n", ".format\r"]) || says.pipes && has(&[".format"]) {
            crate::star_args::formats(&mut ast.body);
        }
        if has(&["next("]) {
            crate::kept_steps::module(&mut ast.body);
        }
        crate::lasting::module(&mut ast.body);
        crate::typing::open_checks(&mut ast.body);
        crate::annotations::aliases(&mut ast.body);
        crate::branch_defs::variables_first(&mut ast.body);
        crate::branch_defs::module(&mut ast.body);
        crate::outlive::module(&mut ast.body);
        crate::rebind::own_variables(&mut ast.body, self.diags);
        crate::nested::module(&mut ast.body);
        crate::class_bodies::lambda_methods(&mut ast.body);
        crate::func_attrs::module(&mut ast.body);
        crate::regex::module(&mut ast.body);
        self.out.syntax_ok &= !diags.iter().any(Diag::is_error);
        self.out.says_exception |= has(&["Exception"]) && has_word(&self.map.file(file).text, "Exception");
        let exits = EXITS.map(|e| has(&[e]));
        self.exits(EXITS.into_iter().zip(exits).filter(|e| e.1).map(|e| e.0));
        self.diags.extend(diags);
        for s in &ast.body {
            if let StmtKind::Import(import) = &s.kind {
                if self.stack.len() == 1 {
                    self.entry = None;
                }
                if let Some(m) = self.import(import, s.span, &path, false) {
                    self.out.imports.insert(s.span, m);
                    if let Import::Module { path, alias: None } = import {
                        if let Some(p) = path.first().filter(|p| path.len() > 1 && std_source(&p.name).is_some()) {
                            self.std_module(&p.name).map(|p| self.out.parents.insert(s.span, p));
                        }
                    }
                }
            }
        }
        self.stack.pop();
        crate::pipes::module(&mut ast, &self.out.mods, &self.out.imports);
        let has = |words: &[&str]| says.any(&self.map.file(file).text, words);
        self.out.drops_names |= !self.keep_names && has(&[", **", ",**"]);
        if has(&["__gt__", "__le__", "__ge__"]) {
            decorate::order(&mut ast.body);
        }
        if has(&["NotImplemented"]) {
            crate::refusal::run(&mut ast.body);
        }
        decorate::class_bodies(&mut ast.body);
        crate::class_bodies::once(&mut ast.body);
        if has(&["singledispatch", "update_wrapper"]) {
            crate::dispatch::run(&mut ast, &self.out.imports, self.diags);
        }
        let says_mixed = crate::typing::run(&mut ast.body, &self.out.mods, &self.out.imports, false, &mut self.out.classes);
        self.out.unpacks |= has(&["asdict", "fields", "is_dataclass"]);
        let reflects = has(&crate::open_attrs::WORDS);
        if reflects {
            self.out.reflects |= crate::open_attrs::module(&mut ast.body, self.diags);
        }
        let hooks = if reflects || has(&["__getattr__", "__setattr__", "__dict__ = self"]) { crate::attr_hooks::take(&mut ast.body) } else { vec![] };
        if has(&["__dict__"]) {
            crate::attr_hooks::own_dicts(&mut ast.body);
        }
        if has(&["__setattr__", "__dict__ = self"]) {
            decorate::set_attributes(&mut ast.body);
        }
        let argparse = has(&["argparse"]) && imports_std(&self.out, &ast.body, "argparse");
        if argparse {
            let main = self.stack.first().unwrap_or(&path);
            let program = main.rsplit('/').next().unwrap_or(main).to_string();
            crate::argparse::run(&mut ast, &mut self.out.imports, &program, self.diags);
        }
        if has(&["unittest"]) && imports_std(&self.out, &ast.body, "unittest") {
            let is_main = self.stack.is_empty() && !self.out.tested;
            let name = path.rsplit('/').next().unwrap_or(&path).trim_end_matches(".wr").to_string();
            crate::unittest::pass(&mut ast, &mut self.out.imports, if is_main { "__main__" } else { &name }, self.diags);
        }
        if has(&["logging", "print_exc", "format_exc"]) {
            crate::logging::run(&mut ast, &self.out.imports);
        }
        if has(&["struct", "array"]) {
            crate::formats::run(&mut ast, &mut self.out.imports, self.diags);
        }
        if has(&["default", "cls"]) && has(&["json"]) {
            crate::jsonable::run(&mut ast, &mut self.out.imports);
        }
        if has(&["SimpleNamespace"]) {
            crate::namespaces::run(&mut ast, &self.out.imports, self.diags);
        }
        if has(&["getattr", "setattr", "hasattr"]) {
            crate::reflect::module(&mut ast.body);
        }
        decorate::second_names(&self.out.mods, &mut ast.body, &mut self.out.imports);
        let replaced = crate::replaced::module(&mut ast.body);
        // The parser marks the empty methods of a `Protocol` with `@abstractmethod`.
        if argparse || replaced || has(&["@", "update_wrapper", "cache", "Protocol", "Enum", "Flag", "NamedTuple", "namedtuple", "__exit__", "__aexit__", "partial", "multiprocessing", "concurrent"]) {
            let (drops, misses) = decorate::run(&mut self.out.mods, &mut ast, &mut self.out.imports, self.keep_names, self.diags);
            self.out.drops_names |= drops;
            self.out.misses_names |= misses;
        }
        crate::star_args::block(&mut ast.body);
        let unions = has(&["Union", "|"]);
        self.out.redirects |= has(&["redirect_stdout"]) || has(&["sys.stdout"]) && decorate::replaced_stdout(&mut ast.body);
        let name = path.rsplit('/').next().unwrap_or(&path).trim_end_matches(".wr").to_string();
        let name = if name == "mod" { path.rsplit('/').nth(1).unwrap_or("mod").to_string() } else { name };
        let id = self.add(Parsed { ast, name, is_std: false, facts: None, unions, mixes: false, says_mixed, inner_uses });
        self.hooks.extend(hooks.into_iter().map(|h| h.of(id)));
        self.letters.insert(file, says.letters);
        self.done.insert(path, id);
        id
    }

    fn import(&mut self, import: &Import, at: Span, from: &str, from_std: bool) -> Option<ModId> {
        // `candidates` come before the standard library, `packages` after it.
        let (mut candidates, packages, std_name, shown, span) = match import {
            Import::File { path, span } => {
                let mut files = vec![self.loader.tidy(normalize(&format!("{}{path}", folder(from))))];
                match self.loader.home(from) {
                    Home::Package(home) => files.retain(|f| is_inside(&home, f)),
                    _ => files.push(self.loader.tidy(normalize(path))),
                }
                (files, vec![], None, path.clone(), *span)
            }
            Import::Module { path, .. } | Import::From { path, .. } => {
                let parts: Vec<&str> = path.iter().map(|p| &*p.name).collect();
                let rel = parts.join("/");
                let span = path.iter().map(|p| p.span).reduce(|a, b| a.to(b)).unwrap_or(at);
                let (files, packages) =
                    if from_std { (vec![], vec![]) } else { module_files(self.loader, from, &self.root, &rel) };
                (files, packages, Some(rel), parts.join("."), span)
            }
        };
        let entry = *self.entry.get_or_insert(span);
        if let Some(found) = self.first_of(&candidates, import, &shown, std_name.as_deref(), entry, span) {
            return found;
        }
        if let Some(name) = std_name.as_deref().filter(|n| from_std || *n != "prelude" && !n.starts_with('_')) {
            if let Some(m) = self.std_module(name) {
                return Some(m);
            }
        }
        if let (Import::Module { path, alias: None }, false) = (import, packages.is_empty()) {
            if let Some(m) = path.first().filter(|_| path.len() > 1).and_then(|p| self.package(import, &p.name, from, entry, span)) {
                self.out.parents.insert(at, m);
            }
        }
        if let Some(found) = self.first_of(&packages, import, &shown, None, entry, span) {
            return found;
        }
        let is_package = !packages.is_empty();
        candidates.extend(packages);
        if let Some(name) = std_name {
            let mut d = Diag::error(span, format!("module `{shown}` not found"), format!("modul `{shown}` tidak ditemukan"));
            if let Some((en, id)) = shown.rsplit_once('.').and_then(|(package, part)| crate::decls::instead(package, part)) {
                self.diags.push(d.help(en, id));
                return None;
            }
            d = d.help(
                format!("looked for `{}` and in the standard library ({})", candidates.join("`, `"), std_list()),
                format!("sudah dicari `{}` dan di pustaka standar ({})", candidates.join("`, `"), std_list()),
            );
            // `from pkg import part` where `pkg` is only a folder.
            let part = match import {
                Import::From { names, .. } => names.iter().find(|n| {
                    let mut folders = candidates.iter().filter_map(|c| c.strip_suffix("mod.wr"));
                    folders.any(|f| ["", "/mod"].iter().any(|end| self.loader.load(&format!("{f}{}{end}.wr", n.0.name)).is_some()))
                }),
                _ => None,
            };
            if let Some((part, _)) = part {
                let part = &part.name;
                d = d.help(
                    format!("`{shown}` is only a folder; write `import {shown}.{part} as {part}`"),
                    format!("`{shown}` hanya folder; tulis `impor {shown}.{part} sebagai {part}`"),
                );
            } else if let Some((en, id)) = self.loader.advice(name.split('/').next().unwrap_or(&name)) {
                d = d.help(en, id);
            } else if let Some(best) = self.similar(&name).filter(|_| !is_package) {
                d = d.help(format!("did you mean `{best}`?"), format!("maksud Anda `{best}`?"));
            }
            self.diags.push(d);
        } else {
            let mut d = Diag::error(span, format!("file \"{shown}\" not found"), format!("berkas \"{shown}\" tidak ditemukan"));
            if matches!(self.loader.home(from), Home::Package(_)) {
                d = d.help(
                    "a package can only import files in its own folder, next to the importing one",
                    "paket hanya bisa mengimpor berkas di foldernya sendiri, di sebelah berkas yang mengimpor",
                );
            }
            self.diags.push(d);
        }
        None
    }

    /// A module with nearly this name.
    fn similar(&self, name: &str) -> Option<String> {
        let mut names = self.loader.packages();
        names.extend(std_module_names().map(String::from));
        crate::scan::best_match(name, names.iter().map(String::as_str))
    }

    /// The package `colors` itself for `import colors.codes`, which makes `colors` known as well, as in Python. Its own
    /// files do not wait for it, and the main file of the project is no module that others need.
    fn package(&mut self, import: &Import, name: &str, from: &str, entry: Span, span: Span) -> Option<ModId> {
        let folder = self.loader.package(name)?;
        let file = ["mod.wr", "main.wr"].map(|f| format!("{folder}{f}")).into_iter().find(|f| self.loader.load(f).is_some())?;
        let is_inside = |file: &str| self.loader.home(file) == Home::Package(folder.clone());
        if self.stack.contains(&file) || !is_inside(&file) || is_inside(from) && !self.done.contains_key(&file) {
            return None;
        }
        self.first_of(&[file], import, name, None, entry, span).flatten()
    }

    /// The first of these files that exists; `Some(None)` if it cannot be used. `shown` is the name in the import.
    fn first_of(&mut self, paths: &[String], import: &Import, shown: &str, std_name: Option<&str>, entry: Span, span: Span) -> Option<Option<ModId>> {
        for path in paths {
            let of_package = path.strip_suffix("main.wr").filter(|_| std_name.is_none());
            if let (Import::From { names, .. }, Some(folder)) = (import, path.strip_suffix("mod.wr").or(of_package)) {
                let is_part = |n: &&(Ident, Option<Ident>)| {
                    ["", "/mod"].iter().any(|end| self.loader.load(&format!("{folder}{}{end}.wr", n.0.name)).is_some())
                };
                self.out.parts.extend(names.iter().filter(is_part).map(|n| n.0.span));
            }
            // The file `re.wr` that says `import re` means the standard module.
            if self.stack.last() == Some(path) && std_name.is_some_and(|n| std_module_names().any(|m| m == n)) {
                continue;
            }
            if let Some(i) = self.stack.iter().position(|p| p == path) {
                let mut cycle: Vec<&str> = self.stack[i..].iter().map(|s| s.as_str()).collect();
                cycle.push(path);
                let cycle = cycle.join(" -> ");
                let mut d = Diag::error(entry, format!("cyclic import: {cycle}"), format!("impor melingkar: {cycle}"));
                if entry != span {
                    d = d.note(span, "the circle closes here", "lingkarannya tertutup di sini");
                }
                self.diags.push(d.help(
                    "move the shared definitions into a third module",
                    "pindahkan definisi yang dipakai bersama ke modul ketiga",
                ));
                return Some(None);
            }
            if let Some(&m) = self.done.get(path) {
                return Some(Some(m));
            }
            if let Some(text) = self.loader.load(path) {
                let file = self.map.add(path.clone(), text);
                let m = self.module(file, path.clone());
                if !matches!(import, Import::File { .. }) {
                    // As in Python: `colors.codes`, not `codes`. The folder of `mod.wr` may be called `wear-colors`.
                    self.out.mods[m.0 as usize].name = shown.to_string();
                }
                return Some(Some(m));
            }
        }
        None
    }
}

/// The folder of a file, with the final slash.
fn folder(file: &str) -> &str {
    file.rfind('/').map_or("", |i| &file[..=i])
}

/// Whether the normalized path leads to something in `folder`.
fn is_inside(folder: &str, path: &str) -> bool {
    let outside = |p: &str| p.starts_with("../") || p.starts_with('/') || p.as_bytes().get(1) == Some(&b':');
    path.strip_prefix(folder).is_some_and(|rest| !outside(rest))
}

/// Files that `import name` in the file `from` can mean, where `name` is `a/b` for `a.b`: first those of the program or
/// package itself, which come before the standard library, then those of other packages, which come after it. `root` is
/// the folder of the main file.
pub fn module_files(loader: &dyn Loader, from: &str, root: &str, name: &str) -> (Vec<String>, Vec<String>) {
    // Next to the importing file, then from the folder of the main file and of the project, so that files in a folder
    // can name the folder.
    let folders = match loader.home(from) {
        Home::Nowhere => vec![folder(from).to_string(), root.to_string()],
        Home::Project(home) => vec![folder(from).to_string(), root.to_string(), home],
        Home::Package(home) => vec![folder(from).to_string(), home],
    };
    let mut own: Vec<String> = vec![];
    for dir in folders {
        for file in [format!("{dir}{name}.wr"), format!("{dir}{name}/mod.wr")] {
            let file = loader.tidy(normalize(&file));
            if !own.contains(&file) {
                own.push(file);
            }
        }
    }
    let (first, rest) = name.split_once('/').map_or((name, None), |(f, r)| (f, Some(r)));
    let package = loader.package(first).map_or(vec![], |dir| match rest {
        Some(rest) => vec![format!("{dir}{rest}.wr"), format!("{dir}{rest}/mod.wr")],
        None => vec![format!("{dir}mod.wr"), format!("{dir}main.wr")],
    });
    (own, package)
}

fn std_list() -> String {
    std_module_names().collect::<Vec<_>>().join(", ").replace('/', ".")
}

/// Uses `/` everywhere and resolves `.` and `..`, so that one file has one name.
pub fn normalize(path: &str) -> String {
    let path = path.replace('\\', "/");
    // `//server/share` is a folder of another machine on Windows.
    let start = if cfg!(windows) && path.starts_with("//") { "//" } else { &path[..usize::from(path.starts_with('/'))] };
    let absolute = !start.is_empty();
    let mut parts: Vec<&str> = vec![];
    for p in path.split('/') {
        match p {
            "" | "." => {}
            ".." if parts.last().is_some_and(|l| *l != "..") => {
                parts.pop();
            }
            ".." if absolute => {}
            _ => parts.push(p),
        }
    }
    format!("{start}{}", parts.join("/"))
}

/// Whether one of the statements imports this module of the library.
pub fn imports_std(l: &Loaded, b: &Block, name: &str) -> bool {
    let std = |m: &ModId| l.mods[m.0 as usize].is_std && l.mods[m.0 as usize].name == name;
    b.iter().filter(|s| matches!(s.kind, StmtKind::Import(_))).filter_map(|s| l.imports.get(&s.span)).any(std)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn library_is_as_the_parser_reads_it() {
        for m in &STD {
            let mut map = SourceMap::new();
            let file = map.add_static(m.name, m.text);
            let (module, diags) = wear_syntax::parse_module(&map, file, &ParseOptions::default());
            assert!(diags.is_empty(), "{} has mistakes", m.name);
            let (facts, body): (Facts, Block) = m.read(file);
            assert!(format!("{body:?}") == format!("{:?}", module.body), "{} is not the same", m.name);
            assert_eq!(format!("{facts:?}"), format!("{:?}", Facts::of(&module.body, m.text)), "{}", m.name);
        }
    }

    #[test]
    fn inside_a_folder() {
        assert!(is_inside("", "a.wr") && is_inside("a/", "a/b.wr") && is_inside("../a/", "../a/b.wr") && is_inside("../", "../b.wr"));
        assert!(!is_inside("", "../a.wr") && !is_inside("", "/a.wr") && !is_inside("", "C:/a.wr") && !is_inside("a/", "ab.wr"));
        assert!(!is_inside("../", "../../a.wr") && !is_inside("/a/", "/b.wr"));
    }

    #[test]
    fn paths() {
        assert_eq!(normalize("a/./b/../c.wr"), "a/c.wr");
        assert_eq!(normalize("../x.wr"), "../x.wr");
        assert_eq!(normalize("/a//b\\c"), "/a/b/c");
        assert_eq!(normalize("\\\\server\\share\\x\\..\\y"), if cfg!(windows) { "//server/share/y" } else { "/server/share/y" });
    }
}
