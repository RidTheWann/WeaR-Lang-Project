//! Loading of source files: imports, search paths, cycles, the embedded standard library.

use crate::{decorate, Loader, Options};
use std::collections::HashMap;
use wear_syntax::ast::{Block, Ident, Import, Module, StmtKind};
use wear_syntax::diag::Diag;
use wear_syntax::source::{FileId, SourceMap, Span};
use wear_syntax::{parse_module, ParseOptions};

/// Index into [`Loaded::mods`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ModId(pub u32);

pub const PRELUDE: ModId = ModId(0);

const STD: &[(&str, &str)] = &[
    ("prelude", include_str!("../../../std/prelude.wr")),
    ("_host", include_str!("../../../std/_host.wr")),
    ("_pack", include_str!("../../../std/_pack.wr")),
    ("_process", include_str!("../../../std/_process.wr")),
    ("abc", include_str!("../../../std/abc.wr")),
    ("argparse", include_str!("../../../std/argparse.wr")),
    ("array", include_str!("../../../std/array.wr")),
    ("base64", include_str!("../../../std/base64.wr")),
    ("binascii", include_str!("../../../std/binascii.wr")),
    ("bisect", include_str!("../../../std/bisect.wr")),
    ("calendar", include_str!("../../../std/calendar.wr")),
    ("cmath", include_str!("../../../std/cmath.wr")),
    ("collections", include_str!("../../../std/collections.wr")),
    ("collections/abc", include_str!("../../../std/collections/abc.wr")),
    ("colorsys", include_str!("../../../std/colorsys.wr")),
    ("concurrent", include_str!("../../../std/concurrent.wr")),
    ("concurrent/futures", include_str!("../../../std/concurrent/futures.wr")),
    ("concurrent/futures/process", include_str!("../../../std/concurrent/futures/process.wr")),
    ("configparser", include_str!("../../../std/configparser.wr")),
    ("contextlib", include_str!("../../../std/contextlib.wr")),
    ("copy", include_str!("../../../std/copy.wr")),
    ("csv", include_str!("../../../std/csv.wr")),
    ("dataclasses", include_str!("../../../std/dataclasses.wr")),
    ("datetime", include_str!("../../../std/datetime.wr")),
    ("decimal", include_str!("../../../std/decimal.wr")),
    ("difflib", include_str!("../../../std/difflib.wr")),
    ("encoding", include_str!("../../../std/encoding.wr")),
    ("enum", include_str!("../../../std/enum.wr")),
    ("errno", include_str!("../../../std/errno.wr")),
    ("fnmatch", include_str!("../../../std/fnmatch.wr")),
    ("fractions", include_str!("../../../std/fractions.wr")),
    ("functools", include_str!("../../../std/functools.wr")),
    ("game", include_str!("../../../std/game.wr")),
    ("getopt", include_str!("../../../std/getopt.wr")),
    ("getpass", include_str!("../../../std/getpass.wr")),
    ("glob", include_str!("../../../std/glob.wr")),
    ("graphlib", include_str!("../../../std/graphlib.wr")),
    ("hashlib", include_str!("../../../std/hashlib.wr")),
    ("heapq", include_str!("../../../std/heapq.wr")),
    ("hmac", include_str!("../../../std/hmac.wr")),
    ("html", include_str!("../../../std/html.wr")),
    ("http", include_str!("../../../std/http.wr")),
    ("io", include_str!("../../../std/io.wr")),
    ("ipaddress", include_str!("../../../std/ipaddress.wr")),
    ("itertools", include_str!("../../../std/itertools.wr")),
    ("json", include_str!("../../../std/json.wr")),
    ("keyword", include_str!("../../../std/keyword.wr")),
    ("logging", include_str!("../../../std/logging.wr")),
    ("math", include_str!("../../../std/math.wr")),
    ("multiprocessing", include_str!("../../../std/multiprocessing.wr")),
    ("operator", include_str!("../../../std/operator.wr")),
    ("os", include_str!("../../../std/os.wr")),
    ("os/path", include_str!("../../../std/os/path.wr")),
    ("pathlib", include_str!("../../../std/pathlib.wr")),
    ("platform", include_str!("../../../std/platform.wr")),
    ("pprint", include_str!("../../../std/pprint.wr")),
    ("queue", include_str!("../../../std/queue.wr")),
    ("random", include_str!("../../../std/random.wr")),
    ("re", include_str!("../../../std/re.wr")),
    ("sched", include_str!("../../../std/sched.wr")),
    ("secrets", include_str!("../../../std/secrets.wr")),
    ("shlex", include_str!("../../../std/shlex.wr")),
    ("shutil", include_str!("../../../std/shutil.wr")),
    ("statistics", include_str!("../../../std/statistics.wr")),
    ("string", include_str!("../../../std/string.wr")),
    ("struct", include_str!("../../../std/struct.wr")),
    ("subprocess", include_str!("../../../std/subprocess.wr")),
    ("sys", include_str!("../../../std/sys.wr")),
    ("tempfile", include_str!("../../../std/tempfile.wr")),
    ("testing", include_str!("../../../std/testing.wr")),
    ("text", include_str!("../../../std/text.wr")),
    ("textwrap", include_str!("../../../std/textwrap.wr")),
    ("threading", include_str!("../../../std/threading.wr")),
    ("time", include_str!("../../../std/time.wr")),
    ("timeit", include_str!("../../../std/timeit.wr")),
    ("tomllib", include_str!("../../../std/tomllib.wr")),
    ("traceback", include_str!("../../../std/traceback.wr")),
    ("types", include_str!("../../../std/types.wr")),
    ("typing", include_str!("../../../std/typing.wr")),
    ("unittest", include_str!("../../../std/unittest.wr")),
    ("urllib", include_str!("../../../std/urllib.wr")),
    ("urllib/parse", include_str!("../../../std/urllib/parse.wr")),
    ("uuid", include_str!("../../../std/uuid.wr")),
    ("warnings", include_str!("../../../std/warnings.wr")),
    ("web", include_str!("../../../std/web.wr")),
    ("zlib", include_str!("../../../std/zlib.wr")),
];

/// Names of the importable standard modules. The ones with a `_` are only for other modules.
pub fn std_module_names() -> impl Iterator<Item = &'static str> {
    STD.iter().map(|m| m.0).filter(|m| *m != "prelude" && !m.starts_with('_'))
}

/// Source text of a standard module, `os/path` for `os.path`; also of the `prelude`.
pub fn std_source(name: &str) -> Option<&'static str> {
    STD.iter().find(|m| m.0 == name).map(|m| m.1)
}

pub struct Parsed {
    pub ast: Module,
    /// Last component of the module path, used in generated names.
    pub name: String,
    pub is_std: bool,
    /// It may contain `A | B`.
    pub unions: bool,
}

/// Errors that `except Exception` does not catch.
pub const EXITS: [&str; 2] = ["SystemExit", "KeyboardInterrupt"];

pub struct Loaded {
    /// Every module after the modules it imports; the prelude comes first.
    pub mods: Vec<Parsed>,
    /// Import statement (by position) to module.
    pub imports: HashMap<Span, ModId>,
    /// For `import os.path` the module `os`, which Python loads too.
    pub parents: HashMap<Span, ModId>,
    /// Names in `from pkg import part` that are files in the folder of the package.
    pub parts: Vec<Span>,
    pub std_modules: Vec<String>,
    /// `print` may have to write to an object.
    pub redirects: bool,
    pub main: ModId,
    /// Every file could be parsed.
    pub syntax_ok: bool,
    /// Those of [`EXITS`] that some module names.
    pub exits: Vec<&'static str>,
    /// Methods of base classes that only their subclasses define.
    pub implied: std::cell::OnceCell<Vec<(crate::ty::DeclId, wear_syntax::ast::FuncDef)>>,
    /// `none`, the first value of a field that gets its own one later.
    pub nothing: std::cell::OnceCell<wear_syntax::ast::Expr>,
}

pub fn load(
    map: &mut SourceMap,
    main: FileId,
    loader: &dyn Loader,
    options: &Options,
    diags: &mut Vec<Diag>,
) -> Loaded {
    let mut l = ModuleLoader {
        map,
        loader,
        options,
        diags,
        done: HashMap::new(),
        stack: vec![],
        entry: None,
        root: String::new(),
        out: Loaded {
            mods: vec![],
            imports: HashMap::new(),
            parents: HashMap::new(),
            parts: vec![],
            std_modules: vec![],
            main: ModId(0),
            syntax_ok: true,
            redirects: false,
            exits: vec![],
            implied: Default::default(),
            nothing: Default::default(),
        },
    };
    l.std_module("prelude");
    let path = normalize(&l.map.file(main).path);
    l.root = path.rfind('/').map_or(String::new(), |i| path[..=i].to_string());
    let main = l.module(main, path, false);
    l.out.main = main;
    if l.map.files.iter().any(|f| !f.path.starts_with("<std>") && ["cache_info", "cache_clear", "cache_parameters"].iter().any(|n| f.text.contains(n))) {
        l.out.mods.iter_mut().filter(|m| !m.is_std).for_each(|m| decorate::count_all(&mut m.ast.body));
    }
    l.out
}

struct ModuleLoader<'a> {
    map: &'a mut SourceMap,
    loader: &'a dyn Loader,
    options: &'a Options,
    diags: &'a mut Vec<Diag>,
    done: HashMap<String, ModId>,
    /// Paths of the modules being loaded, for cycle detection.
    stack: Vec<String>,
    /// The import of the main file that is being followed.
    entry: Option<Span>,
    /// Folder of the main file with the final slash.
    root: String,
    out: Loaded,
}

impl ModuleLoader<'_> {
    fn std_module(&mut self, name: &str) -> Option<ModId> {
        let key = format!("<std>/{name}.wr");
        if let Some(&m) = self.done.get(&key) {
            return Some(m);
        }
        let text = STD.iter().find(|m| m.0 == name)?.1;
        let file = self.map.add(key.clone(), text);
        let id = self.module(file, key, true);
        if name != "prelude" {
            self.out.std_modules.push(name.to_string());
        }
        Some(id)
    }

    fn module(&mut self, file: FileId, path: String, is_std: bool) -> ModId {
        self.stack.push(path.clone());
        let options = ParseOptions {
            dialect: if is_std { None } else { self.options.dialect.clone() },
        };
        let (mut ast, diags) = parse_module(self.map, file, &options);
        if !is_std {
            crate::typing::open_checks(&mut ast.body);
            crate::annotations::aliases(&mut ast.body);
            crate::outlive::module(&mut ast.body);
            crate::rebind::own_variables(&mut ast.body, self.diags);
            crate::nested::module(&mut ast.body);
            crate::func_attrs::module(&mut ast.body);
            crate::regex::module(&mut ast.body);
        }
        self.out.syntax_ok &= !diags.iter().any(Diag::is_error);
        let text = &self.map.file(file).text;
        let here = EXITS.into_iter().filter(|e| path != "<std>/prelude.wr" && text.contains(e));
        let more: Vec<_> = here.filter(|e| !self.out.exits.contains(e)).collect();
        self.out.exits.extend(more);
        self.diags.extend(diags);
        for s in &ast.body {
            if let StmtKind::Import(import) = &s.kind {
                if self.stack.len() == 1 && !is_std {
                    self.entry = None;
                }
                if let Some(m) = self.import(import, s.span, &path, is_std) {
                    self.out.imports.insert(s.span, m);
                    if let (Import::Module { path, alias: None }, false) = (import, is_std) {
                        if let Some(p) = path.first().filter(|p| path.len() > 1 && std_source(&p.name).is_some()) {
                            self.std_module(&p.name).map(|p| self.out.parents.insert(s.span, p));
                        }
                    }
                }
            }
        }
        self.stack.pop();
        let has = |words: &[&str]| !is_std && words.iter().any(|w| self.map.file(file).text.contains(w));
        if has(&["__gt__", "__le__", "__ge__"]) {
            decorate::order(&mut ast.body);
        }
        if !is_std {
            decorate::class_bodies(&mut ast.body);
        }
        if has(&["__setattr__"]) {
            decorate::set_attributes(&mut ast.body);
        }
        if has(&["singledispatch", "update_wrapper"]) {
            crate::dispatch::run(&mut ast, &self.out.imports, self.diags);
        }
        crate::typing::run(&mut ast.body, &self.out.mods, &self.out.imports, is_std);
        let argparse = has(&["argparse"]) && imports_std(&self.out, &ast.body, "argparse");
        if argparse {
            let main = self.stack.first().unwrap_or(&path);
            let program = main.rsplit('/').next().unwrap_or(main).to_string();
            crate::argparse::run(&mut ast, &mut self.out.imports, &program, self.diags);
        }
        if has(&["unittest"]) && imports_std(&self.out, &ast.body, "unittest") {
            let is_main = self.stack.is_empty();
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
        if !is_std {
            decorate::second_names(&self.out.mods, &mut ast.body, &mut self.out.imports);
        }
        // The parser marks the empty methods of a `Protocol` with `@abstractmethod`.
        if argparse || has(&["@", "cache", "Protocol", "Enum", "Flag", "NamedTuple", "namedtuple", "__exit__", "partial", "multiprocessing", "concurrent"]) {
            decorate::run(&mut self.out.mods, &mut ast, &mut self.out.imports, self.diags);
        }
        if !is_std {
            crate::star_args::block(&mut ast.body);
        }
        let unions = has(&["Union", "|"]);
        self.out.redirects |= has(&["redirect_stdout"]) || has(&["sys.stdout"]) && decorate::replaced_stdout(&mut ast.body);
        let name = path.rsplit('/').next().unwrap_or(&path).trim_end_matches(".wr").to_string();
        let name = if name == "mod" { path.rsplit('/').nth(1).unwrap_or("mod").to_string() } else { name };
        self.out.mods.push(Parsed { ast, name, is_std, unions });
        let id = ModId(self.out.mods.len() as u32 - 1);
        self.done.insert(path, id);
        id
    }

    fn import(&mut self, import: &Import, at: Span, from: &str, from_std: bool) -> Option<ModId> {
        let dir = match from.rfind('/') {
            Some(i) => &from[..=i],
            None => "",
        };
        let (candidates, std_name, shown, span) = match import {
            Import::File { path, span } => {
                (vec![normalize(&format!("{dir}{path}")), normalize(path)], None, path.clone(), *span)
            }
            Import::Module { path, .. } | Import::From { path, .. } => {
                let parts: Vec<&str> = path.iter().map(|p| &*p.name).collect();
                let rel = parts.join("/");
                let span = path.iter().map(|p| p.span).reduce(|a, b| a.to(b)).unwrap_or(at);
                let mut files = vec![];
                if !from_std {
                    // Next to the importing file, then from the folder of the main file, so that
                    // files of a package can name the package.
                    for dir in [dir, &self.root] {
                        for file in [normalize(&format!("{dir}{rel}.wr")), normalize(&format!("{dir}{rel}/mod.wr"))] {
                            if !files.contains(&file) {
                                files.push(file);
                            }
                        }
                    }
                }
                (files, Some(rel), parts.join("."), span)
            }
        };
        let entry = *self.entry.get_or_insert(span);
        for path in &candidates {
            if let (Import::From { names, .. }, Some(folder)) = (import, path.strip_suffix("mod.wr")) {
                let is_part = |n: &&(Ident, Option<Ident>)| self.loader.load(&format!("{folder}{}.wr", n.0.name)).is_some();
                self.out.parts.extend(names.iter().filter(is_part).map(|n| n.0.span));
            }
            // The file `re.wr` that says `import re` means the standard module.
            if self.stack.last() == Some(path) && std_name.as_ref().is_some_and(|n| std_module_names().any(|m| m == n)) {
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
                return None;
            }
            if let Some(&m) = self.done.get(path) {
                return Some(m);
            }
            if let Some(text) = self.loader.load(path) {
                let file = self.map.add(path.clone(), text);
                return Some(self.module(file, path.clone(), false));
            }
        }
        if let Some(name) = std_name {
            if from_std || name != "prelude" && !name.starts_with('_') {
                if let Some(m) = self.std_module(&name) {
                    return Some(m);
                }
            }
            let mut d = Diag::error(span, format!("module `{shown}` not found"), format!("modul `{shown}` tidak ditemukan"))
                .help(
                    format!("looked for `{}` and in the standard library ({})", candidates.join("`, `"), std_list()),
                    format!("sudah dicari `{}` dan di pustaka standar ({})", candidates.join("`, `"), std_list()),
                );
            // `from pkg import part` where `pkg` is only a folder.
            let part = match import {
                Import::From { names, .. } => names.iter().find(|n| {
                    let file = |d: &str| normalize(&format!("{d}{name}/{}.wr", n.0.name));
                    self.loader.load(&file(dir)).or_else(|| self.loader.load(&file(&self.root))).is_some()
                }),
                _ => None,
            };
            if let Some((part, _)) = part {
                let part = &part.name;
                d = d.help(
                    format!("`{shown}` is only a folder; write `import {shown}.{part} as {part}`"),
                    format!("`{shown}` hanya folder; tulis `impor {shown}.{part} sebagai {part}`"),
                );
            } else if let Some(best) = crate::scan::best_match(&name, std_module_names()) {
                d = d.help(format!("did you mean `{best}`?"), format!("maksud Anda `{best}`?"));
            }
            self.diags.push(d);
        } else {
            self.diags.push(Diag::error(
                span,
                format!("file \"{shown}\" not found"),
                format!("berkas \"{shown}\" tidak ditemukan"),
            ));
        }
        None
    }
}

fn std_list() -> String {
    std_module_names().collect::<Vec<_>>().join(", ").replace('/', ".")
}

/// Uses `/` everywhere and resolves `.` and `..`, so that one file has one name.
pub fn normalize(path: &str) -> String {
    let path = path.replace('\\', "/");
    let absolute = path.starts_with('/');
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
    let joined = parts.join("/");
    if absolute { format!("/{joined}") } else { joined }
}

/// Whether one of the statements imports this module of the library.
pub fn imports_std(l: &Loaded, b: &Block, name: &str) -> bool {
    let std = |m: &ModId| l.mods[m.0 as usize].is_std && l.mods[m.0 as usize].name == name;
    b.iter().filter(|s| matches!(s.kind, StmtKind::Import(_))).filter_map(|s| l.imports.get(&s.span)).any(std)
}

#[cfg(test)]
mod tests {
    use super::normalize;

    #[test]
    fn paths() {
        assert_eq!(normalize("a/./b/../c.wr"), "a/c.wr");
        assert_eq!(normalize("../x.wr"), "../x.wr");
        assert_eq!(normalize("/a//b\\c"), "/a/b/c");
    }
}
