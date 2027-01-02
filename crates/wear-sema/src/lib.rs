//! Semantic analysis: modules, names, types, monomorphization, lowering to IR.

mod added_methods;
mod aliases;
mod annotations;
mod argparse;
mod asked_none;
mod attr_hooks;
mod attr_props;
mod bits;
mod branch_defs;
mod callables;
mod check;
mod class_attrs;
mod class_bodies;
mod class_vars;
mod containers;
mod decls;
mod decorate;
mod defaults;
mod finish;
mod formats;
mod func_attrs;
mod gen_beside;
mod gen_close;
mod gen_use;
mod hoist;
mod imported;
mod dispatch;
mod draft;
mod enums;
mod generators;
mod implied;
mod inline;
mod inner_classes;
mod jsonable;
mod kept_steps;
mod numbers;
mod kinds;
mod linear;
mod lower;
mod logging;
mod lasting;
mod late_fields;
mod letters;
mod modules;
mod named_lambdas;
mod namespaces;
mod nested;
mod open_attrs;
mod outlive;
mod own_new;
mod pipes;
mod raising;
mod rebind;
mod reflect;
mod refusal;
mod replaced;
mod replaced_classes;
mod regex;
mod sends;
mod sites;
mod star_args;
mod star_lambdas;
mod test_blocks;
#[cfg(test)]
mod tests;
mod tir;
mod ty;
mod typing;
mod unite;
mod unittest;
mod uses;
mod views;
mod walk;
mod ways;

pub use check::MAY_BE_NONE;
pub use modules::{module_files, normalize, std_module_names, std_source};
pub use test_blocks::{list as list_tests, list_unittest, Test};

use draft::Draft;
use wear_ir::Program;
use wear_syntax::diag::Diag;
use wear_syntax::lexer::Lexed;
use wear_syntax::scan;
use wear_syntax::source::{FileId, SourceMap};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target {
    Native,
    Wasm,
    Js,
}

#[derive(Clone, Debug)]
pub struct Options {
    pub target: Target,
    /// Extra dialect (`--lang es`), applied to user files without a `#lang` line.
    pub dialect: Option<String>,
    /// Rejects programs that use a value which may be none without a test, instead of testing it at run time.
    pub strict: bool,
    pub tests: Tests,
}

/// What happens to the tests in the main file, `test "...": ...`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Tests {
    /// They are not a part of the program.
    #[default]
    LeaveOut,
    /// They are checked like the functions of the program.
    Check,
    /// The program runs the one whose number is in the variable `WEAR_TEST` of its environment.
    Run,
}

/// Gives sema access to source files, so the same code runs on disk and in the browser.
/// The standard library is embedded in this crate and does not go through the loader.
pub trait Loader {
    /// Contents of `path`, or None if there is no such file.
    fn load(&self, path: &str) -> Option<String>;

    /// The project or package that the file `path` belongs to. Its files can be imported from each of them.
    fn home(&self, _path: &str) -> Home {
        Home::Nowhere
    }

    /// The folder of the package `name`, with a slash at the end.
    fn package(&self, _name: &str) -> Option<String> {
        None
    }

    /// Names of all packages, for messages.
    fn packages(&self) -> Vec<String> {
        vec![]
    }

    /// The one name of a file that can be reached in several ways.
    fn tidy(&self, path: String) -> String {
        path
    }

    /// English and Indonesian text that helps when the module `name` was not found.
    fn advice(&self, _name: &str) -> Option<(String, String)> {
        None
    }
}

/// What a file is a part of. A folder ends with a slash; the current one is empty.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Home {
    Nowhere,
    /// The folder of the project of the main file.
    Project(String),
    /// A package sees its own files and other packages, but nothing of the program.
    Package(String),
}

pub struct Output {
    pub program: Program,
    pub warnings: Vec<Diag>,
}

/// Compiles the module `main` (already in `map`) and everything it imports.
/// On failure returns every diagnostic found, warnings included, at least one of them an error.
pub fn compile(
    map: &mut SourceMap,
    main: FileId,
    loader: &dyn Loader,
    options: &Options,
) -> Result<Output, Vec<Diag>> {
    compile_read(map, main, None, loader, options)
}

/// The same for who has asked for the [language](SourceMap::language) of the main file before, which gives `read`.
pub fn compile_read(
    map: &mut SourceMap,
    main: FileId,
    mut read: Option<Lexed>,
    loader: &dyn Loader,
    options: &Options,
) -> Result<Output, Vec<Diag>> {
    let files = map.files.len();
    let mut sets = ClassSets::default();
    loop {
        match compile_with(map, main, read.take(), loader, options, &mut sets) {
            Some(result) => return result,
            // The files get the same numbers again, so the places in `sets` stay right.
            None => map.files.truncate(files),
        }
    }
}

/// Assignments to an attribute of a class that is a value, `cls.title = name` in a decorator, and the classes that
/// do not have the attribute. Only the types of the program tell them from those to an object, see `class_vars.rs`.
pub(crate) type ClassSets = wear_syntax::map::HashMap<wear_syntax::source::Span, Vec<wear_syntax::name::Name>>;

/// None: `sets` has grown, and the program has to be read once more.
fn compile_with(
    map: &mut SourceMap,
    main: FileId,
    read: Option<Lexed>,
    loader: &dyn Loader,
    options: &Options,
    sets: &mut ClassSets,
) -> Option<Result<Output, Vec<Diag>>> {
    let mut diags = vec![];
    let mut loaded = modules::load(map, main, read, loader, options, false, sets, &mut diags);
    if diags.iter().any(Diag::is_error) {
        if loaded.syntax_ok {
            // A module is missing: the other imports can still be checked.
            decls::collect(&loaded, (!options.strict).then_some(&[]), &mut diags);
        }
        // Half-parsed code would only cause misleading follow-up errors.
        diags.iter_mut().for_each(rebind::plain_names);
        return Some(Err(diags));
    }
    let mut named = false;
    if loaded.misses_names {
        diags.clear();
        loaded = modules::load(map, main, None, loader, options, true, sets, &mut diags);
        named = true;
    }
    diags.iter_mut().for_each(rebind::plain_names);
    let mut unions = unite::Unions::new(&mut loaded);
    if !options.strict {
        // `x = float(s)`, `x = int(x)`, `print(x)`
        let own = loaded.mods.iter().enumerate().filter(|(_, m)| !m.is_std);
        let sites = own.flat_map(|(i, m)| numbers::variables(&m.ast.body).into_iter().map(move |(n, at)| (modules::ModId(i as u32), n, at)));
        let sites: Vec<_> = sites.collect();
        if !sites.is_empty() {
            unions.split(&mut loaded, &sites, false);
        }
    }
    let mut worst: Option<Vec<Diag>> = None;
    let mut split = false;
    let mut grow = false;
    let mut mix_variables = false;
    let mut share = true;
    // Copies that are noticed only through the container, see `check/shares.rs`, and whether sharing them makes no errors.
    let (mut placed, mut share_placed) = (wear_syntax::map::HashSet::default(), true);
    let mut callables = false;
    let mut any_functions = false;
    // The program without the `**kwargs` of inner functions, if it is being checked with them.
    let mut dropped = None;
    let mut wraps = false;
    let mut any_parts = wear_syntax::map::HashSet::default();
    // Parameters that get functions as values of any kind, and what there was without them, if it had no errors.
    let mut named_params = wear_syntax::map::HashSet::default();
    let mut valid: Option<(Draft, Vec<Diag>)> = None;
    let mut rounds = 0;
    let mut error_values = false;
    // Whether records make errors is tried out once in the beginning and once when nothing else helps.
    let (mut plain_records, mut tried_plain) = (false, false);
    let result = loop {
        // Every round makes the program better or ends the search, as far as we know.
        rounds += 1;
        if rounds > MAX_ROUNDS {
            break earlier(valid.take(), worst);
        }
        let mut wishes = Wishes { wrap_locals: wraps, grow, mix_variables, share, any_functions, named_params: named_params.clone(), any_parts: any_parts.clone(), error_values, ..Wishes::default() };
        wishes.placed = placed.clone();
        wishes.share_placed = share_placed;
        wishes.plain_records = plain_records;
        let found = with_big_stack(|stack| analyze(&loaded, options, stack, &mut wishes));
        if wishes.class_sets.keys().any(|k| !sets.contains_key(k)) {
            sets.extend(wishes.class_sets);
            return None;
        }
        if wishes.wants_error_values && !error_values && !options.strict {
            error_values = true;
            valid = found.ok().or(valid);
            if let Some(at) = modules::mix(&mut loaded, &[], map, loader, options, &mut diags) {
                unions.insert(at);
            }
            continue;
        }
        let more = match found {
            Ok(r) if !wishes.loses_names.is_subset(&named_params) => {
                named_params.extend(wishes.loses_names);
                valid = Some(r);
                continue;
            }
            Ok(r) if wishes.wants_any_functions && !any_functions => {
                any_functions = true;
                valid = Some(r);
                dropped = with_names(&mut loaded, &mut unions, map, main, loader, options, sets).or(dropped);
                unions.lambdas(&mut loaded);
                continue;
            }
            Ok(r) if !wishes.parts.is_subset(&any_parts) => {
                any_parts.extend(wishes.parts);
                valid = Some(r);
                continue;
            }
            Ok(r) if unions.own_params(&mut loaded, &wishes.own_params) => {
                valid = Some(r);
                continue;
            }
            Ok(r) if wishes.wraps && !wraps => {
                valid = Some(r);
                wraps = true;
                continue;
            }
            Ok(r) if !wishes.names || named => break Ok(r),
            Ok(r) => {
                valid = Some(r);
                vec![]
            }
            Err(_) if !wishes.placed.is_subset(&placed) => {
                placed = wishes.placed;
                continue;
            }
            Err(more) => more,
        };
        if !wishes.parts.is_subset(&any_parts) {
            any_parts.extend(wishes.parts);
            worst.get_or_insert(more);
            continue;
        }
        if unions.own_params(&mut loaded, &wishes.own_params) {
            worst.get_or_insert(more);
            continue;
        }
        if wishes.wraps && !wraps {
            wraps = true;
            worst = Some(more);
            continue;
        }
        if wishes.names && !std::mem::replace(&mut named, true) {
            dropped = with_names(&mut loaded, &mut unions, map, main, loader, options, sets);
            if dropped.is_some() {
                continue;
            }
            if valid.is_some() {
                break earlier(valid.take(), worst);
            }
        }
        let failed = more.iter().any(Diag::is_error);
        if plain_records && !tried_plain {
            (plain_records, tried_plain) = (false, true);
            continue;
        }
        if wishes.records && failed && !tried_plain {
            plain_records = true;
            continue;
        }
        if !options.strict && unions.split(&mut loaded, &wishes.open_rebinds, false) {
            split = true;
            worst = worst.or(Some(more));
            continue;
        }
        if wishes.mix.iter().any(|m| !loaded.mods[m.0 as usize].mixes) {
            if let Some(at) = modules::mix(&mut loaded, &wishes.mix, map, loader, options, &mut diags) {
                unions.insert(at);
            }
            loaded.implied = Default::default();
            worst = None;
            continue;
        }
        // A common base class that solves nothing would only make the messages harder to read.
        let count = |ds: &[Diag]| ds.iter().filter(|d| d.is_error()).count();
        if worst.as_ref().is_none_or(|w| count(&more) < count(w) + split as usize) {
            worst = Some(more);
        }
        split = !options.strict && unions.split(&mut loaded, &wishes.rebinds, true);
        if !split && !unions.learn(&mut loaded, &wishes.apart) && !unions.float_lists(&mut loaded, &wishes.float_lists) {
            if !placed.is_empty() && share_placed {
                share_placed = false;
                worst = None;
                continue;
            }
            if wishes.may_share && share {
                share = false;
                continue;
            }
            if wishes.may_grow && !grow {
                grow = true;
                continue;
            }
            if wishes.may_mix_variables && !mix_variables {
                mix_variables = true;
                continue;
            }
            if wishes.callables && !callables {
                callables = true;
                if unions.callables(&mut loaded) {
                    continue;
                }
            }
            if (wishes.callables || callables || !any_parts.is_empty()) && !any_functions {
                any_functions = true;
                unions.no_callables(&mut loaded);
                dropped = with_names(&mut loaded, &mut unions, map, main, loader, options, sets).or(dropped);
                unions.lambdas(&mut loaded);
                continue;
            }
            if let Some((l, u)) = dropped.take() {
                (loaded, unions) = (l, u);
                continue;
            }
            if wishes.records {
                plain_records = true;
                continue;
            }
            break earlier(valid.take(), worst);
        }
    };
    let result = match result {
        // Not before: a program that is checked once more with what was learned may be half-done.
        Ok((draft, warnings)) if cfg!(debug_assertions) => consistent(draft).map(|d| (d, warnings)).map_err(|e| vec![e]),
        r => r,
    };
    let shown = |mut ds: Vec<Diag>| {
        ds.iter_mut().for_each(rebind::plain_names);
        ds
    };
    Some(match result {
        Ok((mut draft, warnings)) => {
            inline::inline(&mut draft, &|f| sites::is_std(map, f));
            draft.trim();
            sites::sites(&mut draft, map);
            diags.extend(shown(warnings));
            Ok(Output { program: draft.done(), warnings: diags })
        }
        Err(more) => {
            diags.extend(shown(more));
            Err(diags)
        }
    })
}

/// What an earlier round gave, if the later ones found nothing better. It was given up because something was missing.
fn earlier(valid: Option<(Draft, Vec<Diag>)>, worst: Option<Vec<Diag>>) -> Result<(Draft, Vec<Diag>), Vec<Diag>> {
    match valid {
        Some((draft, warnings)) => match consistent(draft) {
            Ok(draft) => Ok((draft, warnings)),
            Err(e) => Err(worst.filter(|w| w.iter().any(Diag::is_error)).unwrap_or_else(|| vec![e])),
        },
        None => Err(worst.unwrap_or_default()),
    }
}

/// The same program if it is consistent, and otherwise a message about a mistake in the compiler.
fn consistent(draft: Draft) -> Result<Draft, Diag> {
    let program = draft.done();
    if wear_ir::verify::verify(&program).is_err() { Err(inconsistent(&program)) } else { Ok(Draft::new(program)) }
}

fn inconsistent(program: &Program) -> Diag {
    let list = wear_ir::verify::verify(program).err().unwrap_or_default().join("\n  ");
    Diag::error(
        Default::default(),
        format!("internal compiler error: the generated code is inconsistent\n  {list}"),
        format!("kesalahan internal kompilator: kode yang dihasilkan tidak konsisten\n  {list}"),
    )
}

/// Reads the program once more with the `**kwargs` of functions inside others. The result: what there was before.
fn with_names(
    loaded: &mut modules::Loaded,
    unions: &mut unite::Unions,
    map: &mut SourceMap,
    main: FileId,
    loader: &dyn Loader,
    options: &Options,
    sets: &ClassSets,
) -> Option<(modules::Loaded, unite::Unions)> {
    if !loaded.drops_names {
        return None;
    }
    let mut diags = vec![];
    let mut l = modules::load(map, main, None, loader, options, true, sets, &mut diags);
    if diags.iter().any(Diag::is_error) {
        return None;
    }
    let u = unite::Unions::new(&mut l);
    Some((std::mem::replace(loaded, l), std::mem::replace(unions, u)))
}

/// Function bodies are checked when they are first called, so the depth of the recursion depends
/// on the program. Runs `f` with plenty of stack and tells it how much there is.
#[cfg(not(target_arch = "wasm32"))]
fn with_big_stack<R>(f: impl FnOnce(usize) -> R) -> R {
    /// Lets values with `Rc` cross to the helper thread and back.
    struct Cross<T>(T);
    // SAFETY: the calling thread sleeps until the helper thread has ended, so at no time can two
    // threads touch the values inside.
    unsafe impl<T> Send for Cross<T> {}
    impl<T> Cross<T> {
        fn open(self) -> T {
            self.0
        }
    }
    const SIZE: usize = 256 << 20;
    const SMALL: usize = 1 << 20;
    let mut job = Some(Cross(f));
    let slot = Cross(&mut job);
    std::thread::scope(|s| {
        let spawned = std::thread::Builder::new().stack_size(SIZE).spawn_scoped(s, move || {
            let f = slot.open().take().map(Cross::open);
            Cross(f.map(|f| f(SIZE)))
        });
        match spawned.map(|h| h.join()) {
            Ok(Ok(r)) => r.open(),
            Ok(Err(panic)) => std::panic::resume_unwind(panic),
            Err(_) => None,
        }
    })
    // No thread to be had: work with what is there.
    .unwrap_or_else(|| (job.take().map(Cross::open).expect("not started"))(SMALL))
}

#[cfg(target_arch = "wasm32")]
fn with_big_stack<R>(f: impl FnOnce(usize) -> R) -> R {
    f(700 << 10)
}

const MAX_ROUNDS: u32 = 400;

/// What could make a program valid that had errors.
#[derive(Default)]
struct Wishes {
    /// Classes that need a common base class.
    apart: Vec<unite::Pair>,
    /// Modules in which values of several types meet.
    mix: Vec<modules::ModId>,
    /// Assignments that do not fit the variable, see `rebind.rs`.
    rebinds: Vec<rebind::Site>,
    /// Assignments of something of unknown type to a variable with a type.
    open_rebinds: Vec<rebind::Site>,
    /// Parameters that need a variable of their own, see `rebind::own_param`.
    own_params: Vec<rebind::Site>,
    /// Lists of ints that get floats, see `rebind::float_list`.
    float_lists: Vec<rebind::Site>,
    /// `x = n` and later `x = x / 2`: a variable for whole numbers becomes one for floats only where the
    /// assignment does not make a new variable. `may_grow`: this would help, `grow`: do it.
    may_grow: bool,
    grow: bool,
    /// `x = 1`, `if test: x = "a"`, `print(x)`: the same for a variable whose values have several types where they meet.
    may_mix_variables: bool,
    mix_variables: bool,
    /// A list of texts holds values of any kind because it is changed after it got into one, see `aliases.rs`. If that makes
    /// errors, it is copied.
    may_share: bool,
    share: bool,
    /// The same for lists that change only as a part of such a value: `state["rows"].append(x)`.
    placed: wear_syntax::map::HashSet<wear_syntax::source::Span>,
    share_placed: bool,
    /// A function value is called with names or with another number of arguments, see `callables.rs`.
    callables: bool,
    /// If objects in their place did not help: a function in a list, a dict or a variable is a value of any kind,
    /// which can be called with names. See `check/things.rs`.
    any_functions: bool,
    /// `def command(f): COMMANDS[f.__name__] = f`: a function without the names and the default values of its parameters gets
    /// into a value of any kind here. The caller has to give it as such a value.
    named_params: wear_syntax::map::HashSet<wear_syntax::source::Span>,
    loses_names: wear_syntax::map::HashSet<wear_syntax::source::Span>,
    /// A function inside another one is called with names for its `**kwargs`.
    names: bool,
    /// Functions in literals that get or give values of other types, see `check/tables.rs`.
    parts: wear_syntax::map::HashSet<wear_syntax::source::Span>,
    any_parts: wear_syntax::map::HashSet<wear_syntax::source::Span>,
    /// A function inside another one that is given away is called with values of other types, see `check/versions.rs`.
    wraps: bool,
    wrap_locals: bool,
    /// The program compiles, but a call of a function value with a dict of names would stop it.
    wants_any_functions: bool,
    /// The program has records, see `check/records.rs`, or is to be compiled without them.
    records: bool,
    plain_records: bool,
    /// The program asks for the arguments of errors that are more than one text, see `check/errors.rs`.
    wants_error_values: bool,
    error_values: bool,
    /// New ones for the next round.
    class_sets: ClassSets,
}

fn analyze(loaded: &modules::Loaded, options: &Options, stack: usize, wishes: &mut Wishes) -> Result<(Draft, Vec<Diag>), Vec<Diag>> {
    let mut floats = wear_syntax::map::HashSet::default();
    let mut dynamic = wear_syntax::map::HashSet::default();
    let mut last: Option<check::Checker> = None;
    loop {
        let mut diags = vec![];
        let decls = decls::collect(loaded, (!options.strict).then_some(last.as_ref().map_or(&[], |l| &l.outside)), &mut diags);
        let endless = defaults::endless(&decls, &mut diags);
        let mut c = check::Checker::new(loaded, decls, options.target, stack);
        c.endless_defaults = endless;
        c.find_asked();
        c.strict = options.strict;
        c.grow = wishes.grow;
        c.mix = wishes.mix_variables;
        c.share = wishes.share;
        c.share_placed = wishes.share_placed;
        c.placed = wishes.placed.clone();
        c.any_functions = wishes.any_functions;
        c.error_values = wishes.error_values;
        c.records.plain = wishes.plain_records;
        c.wrap_locals = wishes.wrap_locals;
        c.named_params = wishes.named_params.clone();
        c.any_parts = wishes.any_parts.clone();
        c.global_promos = floats.clone();
        c.global_dynamic = dynamic.clone();
        match last.take() {
            Some(l) => c.resume(l),
            None if !options.strict => c.find_numbers(),
            None => {}
        }
        if !c.run() {
            let before = floats.len() + dynamic.len();
            let shared = |o: &&ty::Origin| o.owner == ty::Owner::Program;
            floats.extend(c.t.restarts.iter().filter(shared).map(|o| o.span));
            dynamic.extend(c.t.dynamic.iter().filter(shared).map(|o| o.span));
            if floats.len() + dynamic.len() > before || c.start_again {
                last = Some(c);
                continue;
            }
        }
        wishes.wants_error_values |= c.errors.needs_values();
        wishes.records |= c.records.used;
        diags.extend(c.report());
        wishes.names |= c.wants_names;
        wishes.wraps |= c.wants_wraps;
        wishes.parts.extend(c.judge_tables());
        wishes.own_params.append(&mut c.own_params);
        if diags.iter().any(Diag::is_error) {
            wishes.class_sets.extend(c.class_sets.drain());
            wishes.callables |= c.wants_callables || c.judge_unsure_counts();
            wishes.placed.extend(c.unshared());
            let name = |d: ty::DeclId| (c.d.ty(d).module, c.d.ty(d).name.clone());
            wishes.rebinds.append(&mut c.rebinds);
            wishes.open_rebinds.append(&mut c.open_rebinds);
            wishes.float_lists.append(&mut c.float_lists);
            wishes.may_grow |= c.may_grow;
            wishes.may_mix_variables |= c.may_mix;
            wishes.may_share |= c.may_share;
            wishes.mix.extend(c.wants_mix.iter());
            wishes.apart.extend(c.apart.iter().map(|(a, b)| (name(*a).0, name(*a).1, name(*b).0, name(*b).1)));
            return Err(diags);
        }
        if c.mix_anyway {
            wishes.mix.extend(c.wants_mix.iter());
            return Err(diags);
        }
        let unshared = c.unshared();
        if !unshared.is_subset(&wishes.placed) {
            wishes.placed.extend(unshared);
            return Err(diags);
        }
        let draft = match finish::finish(&mut c, loaded.std_modules.clone()) {
            Ok(d) => d,
            Err(more) => {
                diags.extend(more);
                return Err(diags);
            }
        };
        let late = c.report();
        diags.extend(late);
        if diags.iter().any(Diag::is_error) {
            return Err(diags);
        }
        c.judge_unsure_counts();
        wishes.loses_names.extend(&c.loses_names);
        wishes.wants_any_functions |= c.wants_any_functions;
        return Ok((draft, diags));
    }
}
