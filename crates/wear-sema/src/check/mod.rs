//! The type checker.
//!
//! Function bodies are checked once per *instance* (function + concrete parameter types), starting
//! from the top-level code. An instance is checked when it is first called, so return types are
//! known where they are needed. When an int literal turns out to be a float after its type was
//! already used, everything the function body has caused is undone and the body is checked again
//! with that literal marked (`Promos`); the set of marks only grows, so this ends.

mod advice;
mod andor;
mod any_keys;
mod asking;
mod attrs;
mod by_class;
mod calls;
mod class_values;
mod class_vars;
mod classes;
mod construct;
mod coros;
mod copying;
mod data;
mod data_class;
mod default_dicts;
mod dynamic;
mod direct;
mod errors;
mod exact;
mod expected;
pub(crate) mod exprs;
mod format;
mod free_format;
mod gens;
mod hopes;
mod unset;
mod infer;
mod iter;
mod lambdas;
mod lines;
mod made;
pub use lambdas::origin_of;
mod late;
mod lazy;
mod mixed;
mod ops;
mod records;
mod reflected;
mod order;
mod outcomes;
mod patterns;
mod sending;
mod shares;
mod spread;
mod stmts;
mod things;
mod tuples;
mod typetest;
mod unbound;
mod tables;
mod versions;
mod watch;
mod widen;

pub(crate) use calls::{same_literal, show_te};

pub use hopes::MAY_BE_NONE;
use hopes::Use;
pub use calls::is_super;
pub use infer::{Op, Why};

use crate::bits::Bits;
use crate::decls::*;
use crate::modules::{Loaded, ModId};
use crate::scan::{self, Name, Writes};
use crate::tir::*;
use crate::ty::*;
use crate::Target;
use wear_syntax::map::{HashMap, HashSet};
use std::cell::OnceCell;
use std::rc::Rc;
use wear_syntax::ast;
use wear_syntax::diag::{Diag, Severity};
use wear_syntax::marks::Mark;
use wear_syntax::source::Span;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VarKind {
    Param,
    /// Created by a plain assignment; belongs to the whole function.
    Plain,
    /// `var`, loop variables, patterns, `except ... as`.
    Block,
    Const,
    /// Made by the compiler.
    Temp,
}

#[derive(Clone, Debug)]
pub struct VarInfo<'a> {
    pub name: Name,
    pub ty: Ty,
    pub span: Span,
    pub kind: VarKind,
    /// Nested function that declares it; `None` for the instance itself.
    pub owner: Option<LamId>,
    /// The variable holds the closure of this local function.
    pub def: Option<&'a ast::FuncDef>,
    /// Local functions defined after this one that it may call.
    pub friends: Vec<VarId>,
}

#[derive(Clone, Copy, Debug)]
pub enum Binding {
    Var(VarId),
    Fn(FnId),
    /// The table of a function with `@cache`.
    Glob(GlobId),
}

/// How the body being checked returns.
#[derive(Clone, Debug)]
pub struct Ret {
    pub ty: Ty,
    /// The type is not annotated.
    pub inferred: bool,
    /// The annotation in programs with a `defaultdict`, see `default_dicts.rs`.
    pub written: Option<Rc<ast::TypeExpr>>,
    /// First `return` with a value, or first `yield`.
    pub first: Option<Span>,
    /// A `with` whose `__exit__` may end the error of a block that never reaches its end.
    pub ended: Option<Span>,
    /// Element type, if the body is that of a generator.
    pub gen: Option<Ty>,
    /// The function is `async`.
    pub is_async: bool,
    /// `if xs is iter: return xs` / `else: return each(xs)` with an `xs` of unknown type: which `return` counts
    /// is not known, so none of them tells the type of the result. The body is checked again.
    pub undecided: bool,
}

#[derive(Clone)]
pub struct Frame {
    pub scopes: Vec<HashMap<Name, Binding>>,
    /// Names that plain assignments of this function create.
    pub plain: Rc<HashMap<Name, Span>>,
    pub globals: HashSet<Name>,
    pub lambda: Option<LamId>,
    pub ret: Ret,
}

/// Where names are looked up. Saved with lambdas that are checked later.
#[derive(Clone)]
pub struct Env {
    pub module: ModId,
    pub is_std: bool,
    pub generics: Vec<(Name, Ty)>,
    pub self_ty: Option<Ty>,
    pub owner: Option<DeclId>,
    pub frames: Vec<Frame>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Root {
    Var(VarId),
    Glob(GlobId),
}

/// `x`, `self.head`, `a.b.c`, `board[r][c]`: something whose type can be narrowed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Path {
    pub root: Root,
    /// Numbers of fields; `ITEM` + n is an element, with the index `Checker::items[n]`, `PART` + n
    /// a part of a tuple, `FIXED` + n a field that nothing changes after `__init__`, and `PROP` + n a property.
    pub fields: Vec<u32>,
}

const ITEM: u32 = 1 << 31;
const PART: u32 = 1 << 30;
const FIXED: u32 = 1 << 29;
const PROP: u32 = 1 << 28;
/// Behind a path: the type is one that the place does not have.
pub(super) const NOT: u32 = PART | FIXED;

impl Path {
    pub fn has_item(&self) -> bool {
        self.fields.iter().any(|f| *f >= ITEM)
    }

    /// Reading it runs code of the program.
    pub fn has_call(&self) -> bool {
        self.fields.iter().any(|f| *f & PROP != 0 && *f < FIXED)
    }

    /// Nothing but the variable itself can change it.
    pub fn is_own(&self) -> bool {
        self.fields.iter().all(|f| *f & (PART | FIXED) != 0 && *f < ITEM)
    }
}

/// The index of an element: a literal, a variable, or a sum of these.
struct Item {
    text: String,
    uses: Vec<Root>,
}

/// What is known at one point of the program.
#[derive(Clone, Default)]
pub struct Flow {
    /// The point cannot be reached.
    pub dead: bool,
    /// The variables of the function and those of the modules that have a value.
    assigned: Bits,
    globs: Bits,
    /// Fields of `self` assigned so far in `__init__`.
    fields: Vec<u32>,
    narrow: Vec<(Path, Ty)>,
    /// What was known until something may have changed it, see `hopes.rs`.
    doubts: Vec<(Path, Ty)>,
}

impl Flow {
    pub fn set_var(&mut self, v: VarId) {
        self.assigned.insert(v.ix());
    }
    pub fn unset_var(&mut self, v: VarId) {
        self.assigned.remove(v.ix());
    }
    pub fn unset_glob(&mut self, g: GlobId) {
        self.globs.remove(g.ix());
    }
    pub fn has_var(&self, v: VarId) -> bool {
        self.dead || self.assigned.contains(v.ix())
    }
    /// Everything that has a value in `o`, which was reached from here.
    pub fn gain(&mut self, o: Flow) {
        if o.dead {
            // Never reached, but the generated code has to end here all the same.
            self.assigned = o.assigned.filled();
            return;
        }
        self.assigned.extend(&o.assigned);
        self.globs = o.globs;
        self.fields = o.fields;
    }
    pub fn join(mut self, o: Flow) -> Flow {
        if self.dead {
            return o;
        }
        if o.dead {
            return self;
        }
        let mut doubts = vec![];
        for n in self.narrow.iter().chain(&self.doubts) {
            let sure = self.narrow.contains(n) && o.narrow.contains(n);
            if !sure && (o.narrow.contains(n) || o.doubts.contains(n)) && !doubts.contains(n) {
                doubts.push(n.clone());
            }
        }
        self.assigned.retain(&o.assigned);
        self.globs.retain(&o.globs);
        self.fields.retain(|g| o.fields.contains(g));
        self.narrow.retain(|n| o.narrow.contains(n));
        Flow { doubts, ..self }
    }
}

#[derive(Clone, Default, Debug)]
pub struct Promos {
    /// Int literals that must be floats.
    pub lits: HashSet<Span>,
    /// Int literals that must be a `Json`, because one is added to them.
    pub dynamic: HashSet<Span>,
    /// The inferred return type must be optional because of a `return none`.
    pub ret_opt: bool,
    /// Loops, by position, that end a round with a variable that may be none again.
    pub loops: HashSet<(Span, Name)>,
}

/// A loop around the current point.
#[derive(Default)]
pub struct LoopCx {
    /// What is known at every `break`.
    pub breaks: Vec<Flow>,
    /// Variables that the body assigns and that are not none at the start of every round, as long
    /// as this also holds at its end.
    pub kept: Vec<(Path, Ty)>,
    pub span: Span,
    /// For loops with `else`: `break` sets it.
    pub flag: Option<VarId>,
    /// The first round takes place for certain. `nexts`: what is known at every `continue`.
    pub sure: bool,
    pub nexts: Vec<Flow>,
}

/// State while the body of `__init__` is checked.
pub struct InitCx {
    pub class: Ty,
    /// Uses of `self` as a whole, with the fields that had no value at that point.
    /// The name: only this method needs them.
    pub escapes: Vec<(Span, Vec<u32>, Option<Name>)>,
    /// Fields read before they were assigned.
    pub early: Vec<(Span, u32)>,
    /// `self` was used for something else than its fields.
    pub leaks: bool,
    /// Structs are built from separate variables, one per field.
    pub struct_fields: Option<Vec<VarId>>,
}

/// The code that is being checked.
#[derive(Clone, Copy, Default)]
pub enum Checked<'a> {
    /// Nobody wrote the code of a constructor.
    #[default]
    Nothing,
    Function(&'a ast::Code),
    Module(&'a ast::Block),
}

impl Ctx<'_> {
    /// What happens to names in the code. Made when something asks: this is seldom so for the code of a module, which
    /// is long.
    pub fn writes(&self) -> &Rc<Writes> {
        self.written.get_or_init(|| match self.code {
            Checked::Nothing => Rc::default(),
            Checked::Function(f) => f.writes().clone(),
            Checked::Module(b) => Rc::new(scan::writes(b)),
        })
    }

    /// The same for a part of it, such as the body of a loop.
    pub fn writes_in(&self, part: &ast::Block) -> Writes {
        let only_calls = matches!(self.code, Checked::Function(f) if !f.marks().has(Mark::TESTS));
        Writes::of(part, only_calls)
    }
}

pub struct Ctx<'a> {
    pub inst: InstId,
    pub env: Env,
    pub vars: Vec<VarInfo<'a>>,
    pub flow: Flow,
    pub loops: Vec<LoopCx>,
    /// The loop that `run_loop` is about to begin.
    pub next_loop: LoopCx,
    /// The expression that stands as a statement.
    pub alone: Option<Span>,
    /// What has to run before and after the statement that is being checked, see `class_vars.rs`.
    pub stmt_first: TBlock,
    pub stmt_last: TBlock,
    pub promos: Promos,
    pub want_ret_opt: bool,
    pub diags: Vec<Diag>,
    pub code: Checked<'a>,
    written: OnceCell<Rc<Writes>>,
    /// Names assigned once, with a number that is written in the program.
    pub fixed: HashMap<Name, i64>,
    pub init: Option<InitCx>,
    /// Variables of the enclosing `except` blocks, for a bare `raise`.
    pub caught: Vec<VarId>,
    /// What the generators return whose ends the `except` blocks around this place may catch.
    pub ended: Vec<Vec<Ty>>,
    /// Of the `try` statements whose bodies are being checked.
    pub handlers: Vec<&'a ast::Handler>,
    /// The function whose arguments are being counted, and what raises an error because they are wrong.
    pub called: Option<FnId>,
    pub miscounted: Option<TExpr>,
    pub in_finally: bool,
    /// Dead code comes from a type test that is decided for this instance: no warning.
    pub quiet: bool,
    /// Inside a statement that is never reached and not compiled.
    pub skipping: bool,
    /// See `unset.rs`.
    pub tested: Vec<unset::Tested>,
    /// Only the text of the expression at this place matters: `a if c else b` may mix types.
    pub as_text: Option<Span>,
    /// The library takes anything that can be iterated for the expression at this place, a list or a set is made of it.
    pub collecting: Option<Span>,
    /// Variables that count the rounds of a loop, see `exact.rs`.
    pub counters: HashSet<VarId>,
    /// The next expression is the result of this function, whose return type is not known yet.
    pub result: Option<Name>,
    /// Local functions with more than one closure, and the first closures, see `versions.rs`.
    pub versions: Vec<versions::Version>,
    pub made: HashMap<VarId, LamId>,
    first_var: usize,
    /// Places that create types from this one on belong to this check.
    first_site: usize,
    first_lam: usize,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct InstKey {
    /// `None` for constructors; then `init` is the `__init__` they call.
    pub func: Option<FnId>,
    pub init: Option<InstId>,
    pub self_ty: Option<Ty>,
    pub generics: Vec<Ty>,
    pub params: Vec<Ty>,
}

#[derive(Clone, Debug)]
pub enum InstKind {
    Fn(FnId),
    /// Allocates an object, fills in the defaults and calls `__init__`.
    Ctor { class: Ty, init: Option<InstId> },
    Module(ModId),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InstState {
    Queued,
    Checking,
    Done,
}

pub struct Body<'a> {
    pub vars: Vec<VarInfo<'a>>,
    pub params: Vec<VarId>,
    pub stmts: TBlock,
}

pub struct Inst<'a> {
    pub kind: InstKind,
    pub key: Option<Rc<InstKey>>,
    pub name: String,
    pub generics: Vec<(Name, Ty)>,
    pub self_ty: Option<Ty>,
    /// Parameter types, `self` included.
    pub params: Vec<Ty>,
    pub ret: Ty,
    pub ret_inferred: bool,
    pub state: InstState,
    pub body: Option<Body<'a>>,
    pub diags: Vec<Diag>,
    /// First call.
    pub at: Span,
    /// The same number in every round of checking (`late.rs`).
    pub trace: u64,
    pub parent: Option<InstId>,
    /// Diagnostics need to say for which types the function was compiled.
    pub generic: bool,
    pub never_returns: bool,
    /// What was compiled for these types only raises errors.
    pub only_raises: bool,
    pub leaks_self: bool,
    /// Fields of other base classes that this `__init__` leaves without a value.
    pub unset: Vec<u32>,
    /// Leaves out code that never runs with these arguments, see `is_idle`.
    pub idle: bool,
    /// `def put(d, k, x): d[k] = x` with a `dict[str, int]` and a str: the type that the elements have, and that of the
    /// value. The caller may know where the dict comes from.
    pub wider: Vec<(Ty, Ty)>,
}

#[derive(Clone)]
pub enum LamSrc<'a> {
    Lambda { params: &'a [ast::Param], body: &'a ast::LambdaBody },
    Def(&'a ast::FuncDef),
    /// A function or type name used as a value.
    Name(&'a ast::Expr),
    /// `obj.method` used as a value; the object is in the variable.
    Method(VarId, Name),
    /// A function among values of any kind, see `things.rs`.
    Any(things::AnyFn<'a>),
    /// Generator expression.
    Gen { elt: &'a ast::Expr, clauses: &'a [ast::CompClause], head: Rc<gens::GenHead> },
}

pub enum LamState {
    /// Waits until its parameter types are known.
    Pending,
    Checking,
    Done(TBlock),
}

pub struct Lam<'a> {
    pub src: LamSrc<'a>,
    /// Position of the enclosing function in the context stack.
    pub ctx: usize,
    pub params: Vec<Ty>,
    pub param_vars: Vec<VarId>,
    pub ret: Ty,
    pub state: LamState,
    /// Where to continue when the parameter types become known. Kept for undoing.
    pub env: Option<Rc<(Env, Flow)>>,
    /// What the body assigns.
    pub writes: Option<Rc<Writes>>,
    pub diags: Vec<Diag>,
    pub span: Span,
    pub name: String,
    /// Smallest and largest number of arguments of a named function, until a call decides.
    pub arity: Option<(usize, usize)>,
    /// `list` or `int` with one argument, until a call has none: `factory = list` and then `factory()`.
    pub or_none: bool,
    /// The function or method that it calls, for comparing function values.
    pub origin: Option<String>,
    /// `__qualname__`
    pub called: String,
    /// The function in this variable gives it its name.
    pub called_as: Option<VarId>,
    /// Not 0: one more closure of a local function, see `versions.rs`.
    pub version: u64,
}

impl Lam<'_> {
    pub fn is_async(&self) -> bool {
        matches!(&self.src, LamSrc::Def(d) if d.is_async)
    }

    pub fn yields(&self) -> bool {
        match &self.src {
            LamSrc::Lambda { body: ast::LambdaBody::Block(b), .. } => scan::yields(b),
            LamSrc::Def(d) => d.body.yields(),
            LamSrc::Gen { .. } => true,
            _ => false,
        }
    }
}

/// Field types of one class or struct instance such as `Stack[int]`.
pub struct Nom {
    pub args: Vec<Ty>,
    /// Inherited fields first.
    pub fields: Vec<(Name, Ty)>,
    pub base: Option<Ty>,
    /// One of the types that are made without end; reported.
    pub endless: bool,
}

/// A virtual call that was checked: every subclass created anywhere must get an instance.
#[derive(Clone)]
pub struct VirtReq {
    pub class: Ty,
    pub method: Name,
    pub inst: InstId,
}

pub struct GlobState {
    pub ty: Ty,
    /// Value to use instead of the variable, for constants with a literal value.
    pub literal: Option<TExpr>,
}

pub struct Snapshot {
    trail: usize,
    insts: usize,
    queue: usize,
    lambdas: usize,
    lam_log: usize,
    pending: Vec<LamId>,
    constructed: usize,
    virt: usize,
    needs: usize,
    op_log: usize,
    nom_log: usize,
    restarts: usize,
    dynamic: usize,
    fns: usize,
    put_off: usize,
    open_code: usize,
    skipped: usize,
    sites: usize,
    /// Number of type variables.
    vars_total: usize,
    tables: [usize; 4],
    globals: usize,
    /// Variables of every suspended function: closures checked meanwhile add to them.
    vars: Vec<usize>,
}

pub struct Checker<'a> {
    pub d: Decls<'a>,
    pub loaded: &'a Loaded,
    pub target: Target,
    pub t: Types,
    pub insts: Vec<Inst<'a>>,
    pub keys: HashMap<Rc<InstKey>, InstId>,
    queue: Vec<InstId>,
    pub lambdas: Vec<Lam<'a>>,
    lam_log: Vec<LamId>,
    pending: Vec<LamId>,
    ctxs: Vec<Ctx<'a>>,
    cur: usize,
    noms: Vec<Vec<Nom>>,
    nom_log: Vec<DeclId>,
    /// The type expression that is being looked up, and how many parts it has so far.
    lowered: (u32, Span),
    /// What written types mean, by the places of their trees, if they always mean the same.
    written: HashMap<*const ast::TypeExpr, Ty>,
    /// Classes of which objects are created.
    pub constructed: made::Made,
    pub virt: Vec<VirtReq>,
    virt_known: HashSet<(InstId, Ty)>,
    /// By the class in the request.
    virt_places: made::Places,
    /// Operations on types that were not known yet. Only `drain` takes some out, when no function is being checked.
    needs: Vec<(Op, Ty, Span)>,
    /// Type-directed operations that are possible, with the method that implements them (if any).
    pub ops: HashMap<(Op, Ty), Option<InstId>>,
    /// See `free_format.rs`.
    texts: Option<HashMap<Span, Name>>,
    /// Operations that some part of the type cannot do; every use is reported.
    failed_ops: HashSet<(Op, Ty)>,
    /// Literals of sets and dicts whose type is known from elsewhere: a mistake in it may have been reported there.
    told_keys: HashSet<Span>,
    op_log: Vec<(Op, Ty)>,
    /// Texts of classes in it.
    text_places: made::Places,
    promo_cache: HashMap<Rc<InstKey>, Promos>,
    pub global_promos: HashSet<Span>,
    /// Where a variable gets `d.keys()`: `&` and the like take it as a set.
    pub view_vars: HashMap<Span, &'static str>,
    /// Variables with the name of a class, `t = type(x)`.
    pub class_names: HashSet<Span>,
    /// The `()` in `for x in graph.get(node, ()):`
    pub looped: HashSet<Span>,
    /// The same for literals that must be a `Json`.
    pub global_dynamic: HashSet<Span>,
    /// `--strict`: a value that may be none has to be tested before it is used.
    pub strict: bool,
    /// Functions in lists, dicts and variables become values of any kind.
    pub any_functions: bool,
    /// Parameters to which functions are given as such a value, and those for which that would help.
    pub named_params: HashSet<Span>,
    /// Errors keep arguments of any kind and `e.args` gives them, see `errors.rs`; `errors`: what the program does with them.
    pub error_values: bool,
    pub errors: errors::ErrorUse,
    pub loses_names: HashSet<Span>,
    /// See [`crate::ClassSets`].
    pub class_sets: crate::ClassSets,
    /// The types of functions with default values that are used as values, and those of the function values (parameters, or
    /// `None` for other places) that are called with a list of arguments.
    some_arity: Vec<Ty>,
    /// `a and b` in `any(a and b for ...)` and as a statement: only the truth of the value counts.
    truths: HashSet<Span>,
    unsure_counts: Vec<(Option<Span>, Ty)>,
    /// It would help if functions became values of any kind.
    pub wants_any_functions: bool,
    /// Some place asks which values there are among those of any kind, see `things.rs`; how many there were at the end of the last pass.
    asked_held: bool,
    held_before: usize,
    /// The library calls a function of the program with values of any kind.
    calls_any: bool,
    /// A loop over a value of any kind took it for a list, see [`Checker::holds_steps`].
    missed_steps: bool,
    /// Classes of the program that stand among values of any kind, and whether something has asked for them.
    class_values: HashSet<DeclId>,
    asked_class_values: bool,
    /// A method of a `Json` itself is wanted.
    plain_json: bool,
    held_known: (usize, Vec<Ty>),
    /// Methods without a `return` that give none, because others in their place give a value; by the place of the name.
    gives_none: HashSet<Span>,
    tables: tables::Tables,
    /// Functions in literals that are values of any kind, see `tables.rs`.
    pub any_parts: HashSet<Span>,
    /// A function inside another one that uses its variables has parameters without a type.
    has_open_locals: bool,
    /// Such a function is given away as a closure that calls it, see `versions.rs`. `wants_wraps`: this would help.
    pub wrap_locals: bool,
    pub wants_wraps: bool,
    /// How many arguments around this one are tried without the type of the parameter, see `versions.rs`.
    tries: u32,
    /// The type of the result of the call that is being checked, see `linked_result`.
    linked: Option<Ty>,
    /// An assignment of a float makes a variable that began with an int one for floats. `may_grow`: this would have helped.
    pub grow: bool,
    pub may_grow: bool,
    /// The same for a variable that holds values of several types where it is used.
    pub mix: bool,
    pub may_mix: bool,
    /// The assignment to a variable that is checked now stands behind its type: `n: int = f()`.
    typed_store: bool,
    /// A list that is changed after it got into a `Json` holds such values itself. `may_share`: there is one.
    pub share: bool,
    pub may_share: bool,
    /// What the program does with variables that get into values of any kind, see `aliases.rs`.
    aliases: Option<Rc<crate::aliases::Aliases>>,
    /// Lists and dicts that were copied into a `Json` although their variable is used afterwards, and the ways to
    /// values of any kind that change, see `shares.rs`.
    copied: Vec<Span>,
    inner_changes: Vec<crate::ways::Key>,
    /// Every `{}` that becomes a `Json`, and the ways to dicts that get keys that may be no texts.
    empties: Vec<Span>,
    /// Annotations `dict[K, V]` that get a `defaultdict`, see `default_dicts.rs`.
    defaults_at: Vec<Span>,
    default_dict: Option<DeclId>,
    /// Classes of the program directly below `BaseException`.
    own_exits: Vec<DeclId>,
    other_keys: Vec<crate::ways::Key>,
    /// Places where such a copy would make a difference. `share_placed`: they can be shared without errors.
    pub placed: HashSet<Span>,
    pub share_placed: bool,
    /// A function value is called in a way that only an object with `__call__` allows.
    pub wants_callables: bool,
    /// Places and types of `*args` and `**options` of local functions, see `is_rest`.
    rest_places: HashSet<Span>,
    rest_types: HashSet<Ty>,
    /// Where the call in the body of a function as a value of any kind is being checked.
    any_body_in: Option<usize>,
    /// A function inside another one needs the `**options` that the parser has dropped, see `ParseOptions::keep_names`.
    pub wants_names: bool,
    pub globals: Vec<GlobState>,
    /// Diagnostics that do not belong to an instance.
    pub diags: Vec<Diag>,
    stack_base: usize,
    stack_limit: usize,
    /// Module initialisation instances in run order.
    pub module_insts: Vec<InstId>,
    /// `__uncaught` of the prelude.
    pub uncaught: Option<InstId>,
    /// `__raise_key`, `__raise_index` and so on, in the order of [`Stop`].
    pub raisers: Vec<InstId>,
    /// `__close_files` of the prelude, in programs that open files.
    pub close_files: Option<InstId>,
    /// `__at_end` of `std/_process.wr`, in programs with that module.
    pub at_end: Option<InstId>,
    /// Types of places that had to become wider, for the next pass.
    pub widened: HashMap<late::Site, late::Learned>,
    /// The types of some global or field were too narrow.
    pub start_again: bool,
    pass: u32,
    items: std::cell::RefCell<Vec<Item>>,
    /// The names in `TyK::Named`, as they stand in a call.
    arg_names: HashMap<Name, &'a ast::Ident>,
    /// See `scan::changed_fields`.
    changed_fields: Rc<HashSet<Name>>,
    /// Base classes of the program that get no objects of their own.
    unmade: HashSet<DeclId>,
    /// Methods with other forms in classes below, see `by_class.rs`.
    forms_known: HashMap<(DeclId, FnId), bool>,
    /// Classes that such a call left out because there is no object, and those that an earlier pass has found objects of.
    left_out: HashSet<DeclId>,
    made_before: HashSet<DeclId>,
    /// Every `except` for an error that only the program itself can raise.
    /// Locals made by a plain assignment that hide a global.
    shadows: Vec<(GlobId, Span)>,
    /// Variables that never get a value: declared in dead code, or by a call that always raises.
    /// Nobody has to know their types.
    pub valueless: HashSet<Span>,
    /// Globals that are assigned once, with a number that is written in the program.
    fixed_globals: HashMap<GlobId, i64>,
    /// The loop that asks for a source can run over elements of different types (`mixed.rs`).
    mixed_loop: bool,
    /// Classes without a common base class that are used in the same place.
    pub apart: Vec<(DeclId, DeclId)>,
    /// Assignments that do not fit the variable, see `rebind.rs`.
    pub rebinds: Vec<crate::rebind::Site>,
    /// `g = make()` where nobody knows yet what `make` returns: if it is not of the type of `g`, the mistake shows
    /// somewhere else.
    pub open_rebinds: Vec<crate::rebind::Site>,
    /// Parameters that get values of any kind later, see `tables.rs`.
    pub own_params: Vec<crate::rebind::Site>,
    /// `xs = [x / 2 for x in xs]` where `xs` holds ints.
    pub float_lists: Vec<crate::rebind::Site>,
    /// How often the type of a variable became the common base class of two values.
    joined: u32,
    /// The call `super().f()` that is checked now.
    pub super_at: Option<Span>,
    /// The call `Base.area(o)`: that method of `Base` runs, whatever the class of `o` is.
    pub itself_at: Option<Span>,
    /// The comparison in the `assert` that is being checked, if `wear test` may have to explain it.
    watch: Option<watch::Watch<'a>>,
    /// Modules where values of several types meet, see `modules::mix`.
    pub wants_mix: std::collections::BTreeSet<ModId>,
    /// Parameters without a type that get dicts or lists: (with elements of a plain type, of any kind).
    kinds: HashMap<Span, (bool, bool)>,
    /// Those that get elements of any kind in every call.
    any_kind: HashSet<Span>,
    /// `Box[?]` in `isinstance(x, Box)`, where `class Box(Generic[T])`.
    open_tests: HashSet<Ty>,
    /// Those that no use of the object has told the types.
    pub loose_tests: HashSet<Ty>,
    /// The program is valid without them, but would not do what Python does.
    pub mix_anyway: bool,
    /// What to say about places where values of several types got a common type.
    mixtures: HashMap<Span, Diag>,
    /// The warnings about copies, see `shares.rs`.
    copies: HashMap<Span, Diag>,
    /// Functions that return an `int` in one place and a `float` in another, with the note about it.
    floats: HashMap<String, Diag>,
    /// Globals that functions read.
    read_in_fns: HashSet<GlobId>,
    /// Uses of values whose type is not known yet.
    put_off: Vec<late::Open>,
    /// Uses that are errors: their type never becomes known.
    hopeless: HashSet<(u64, Span)>,
    /// Loops over elements of unknown type and closures with such a parameter, with that type.
    open_code: Vec<(Ty, (u64, Span))>,
    /// Those of them that never run, because nothing ever puts an element there or calls them.
    /// The flag: also with a type that was only guessed.
    idle: HashMap<(u64, Span), bool>,
    /// Types of values that skipped code would have needed: they have to stay unknown.
    skipped: Vec<late::Skipped>,
    /// Code that seemed to get no values in an earlier pass, but does.
    awake: HashSet<(u64, Span)>,
    /// Places that created an unknown type, with the type.
    sites: Vec<(late::Site, Ty, std::ops::Range<u32>)>,
    /// Types that earlier rounds have found out for such places. Never undone.
    hints: HashMap<late::Site, late::Learned>,
    /// Places that keep ints and floats apart.
    numbers: crate::numbers::Numbers,
    /// Dicts with ints and floats, see `records.rs`.
    pub records: records::Records,
    /// A place has become a `Json` in this round, and what was found out about others may depend on its old type.
    outdated: bool,
    /// Number of arguments that function names used as values are called with.
    arities: HashMap<(u64, Span), usize>,
    /// What the functions that are done do besides returning a value.
    inst_acts: Vec<Option<order::Acts>>,
    /// Functions to be checked again when all others are done.
    waiting: Vec<InstId>,
    /// Fields without a value in `__init__` that the program sets to none later: reading them is no mistake then.
    late_none: HashSet<(DeclId, Name)>,
    /// Fields that code outside the class makes.
    pub outside: Vec<crate::late_fields::Outside>,
    /// Nothing is left that could tell more types.
    closing: bool,
    /// The class that the next call of a class method names.
    cls: Option<Ty>,
    /// Defaults of fields that would never end, see `defaults.rs`.
    pub endless_defaults: HashSet<Span>,
    /// Calls whose value the program compares with none, see `asked_none.rs`.
    asked_none: HashSet<Span>,
    /// Defaults that are being checked, each with the function it is checked in.
    defaults: Vec<(usize, Span)>,
    /// The same around the function that is being checked, which runs later.
    outer_defaults: Vec<(usize, Span)>,
    /// How many instances functions and constructors (the flag) have asked for while they were compiled themselves.
    nested: HashMap<(Name, Span, bool), u32>,
}

/// Address of a local variable: a cheap way to see how deep the recursion is.
#[inline(never)]
fn stack_here() -> usize {
    let x = 0u8;
    std::hint::black_box(&x) as *const u8 as usize
}

impl<'a> Checker<'a> {
    /// Takes over what an earlier pass has found out about types that were too narrow.
    pub fn resume(&mut self, mut last: Checker<'a>) {
        last.t.restart();
        self.t = last.t;
        self.hints.extend(last.widened.iter().map(|(s, k)| (*s, k.clone())));
        self.widened = last.widened;
        self.numbers = last.numbers;
        self.records = last.records;
        self.mixtures = last.mixtures;
        self.floats = last.floats;
        self.any_kind = last.any_kind;
        self.pass = last.pass + 1;
        self.changed_fields = last.changed_fields;
        self.unmade = last.unmade;
        self.made_before = last.made_before;
        self.awake = last.awake;
        self.late_none = last.late_none;
        self.outside = last.outside;
        self.held_before = last.held_before;
        self.class_values = last.class_values;
        self.gives_none = last.gives_none;
        self.nested = last.nested;
        self.nested.retain(|_, n| *n >= classes::MOST_NESTED);
    }

    pub fn find_asked(&mut self) {
        if !self.strict && self.loaded.mods.iter().any(|m| m.is_std && m.name == "re") {
            let mods = self.loaded.mods.iter().filter(|m| !m.is_std);
            mods.for_each(|m| crate::asked_none::places(&m.ast.body, &mut self.asked_none));
        }
    }

    pub fn find_numbers(&mut self) {
        for m in self.loaded.mods.iter().filter(|m| !m.is_std) {
            self.numbers.add(&m.ast.body);
        }
    }

    pub fn new(loaded: &'a Loaded, d: Decls<'a>, target: Target, stack_size: usize) -> Self {
        let mut t = Types::new();
        t.decl_names = d.types.iter().map(|x| x.name.clone()).collect();
        let noms = d.types.iter().map(|_| vec![]).collect();
        let default_dict = default_dicts::class_of(loaded, &d);
        let is_exit = |t: &TypeDecl| !loaded.mods[t.module.0 as usize].is_std && t.generics.is_empty() && t.base.is_some_and(stmts::is_base_exception);
        let own_exits = (0..).map(DeclId).zip(&d.types).filter(|(_, t)| is_exit(t)).map(|(d, _)| d).collect();
        Checker {
            d,
            loaded,
            target,
            t,
            insts: vec![],
            keys: HashMap::default(),
            queue: vec![],
            lambdas: vec![],
            lam_log: vec![],
            pending: vec![],
            ctxs: vec![],
            cur: 0,
            noms,
            nom_log: vec![],
            lowered: (0, Span::default()),
            written: HashMap::default(),
            constructed: made::Made::default(),
            virt: vec![],
            virt_known: HashSet::default(),
            virt_places: made::Places::default(),
            needs: vec![],
            texts: None,
            ops: HashMap::default(),
            failed_ops: HashSet::default(),
            told_keys: HashSet::default(),
            op_log: vec![],
            text_places: made::Places::default(),
            promo_cache: HashMap::default(),
            global_promos: HashSet::default(),
            view_vars: HashMap::default(),
            class_names: HashSet::default(),
            looped: HashSet::default(),
            global_dynamic: HashSet::default(),
            strict: false,
            any_functions: false,
            named_params: HashSet::default(),
            error_values: false,
            errors: Default::default(),
            loses_names: HashSet::default(),
            class_sets: HashMap::default(),
            some_arity: vec![],
            truths: HashSet::default(),
            unsure_counts: vec![],
            wants_any_functions: false,
            calls_any: false,
            asked_held: false,
            held_before: 0,
            missed_steps: false,
            class_values: HashSet::default(),
            asked_class_values: false,
            plain_json: false,
            held_known: (0, vec![]),
            gives_none: HashSet::default(),
            tables: Default::default(),
            any_parts: HashSet::default(),
            has_open_locals: false,
            wrap_locals: false,
            wants_wraps: false,
            tries: 0,
            linked: None,
            grow: false,
            may_grow: false,
            mix: false,
            may_mix: false,
            typed_store: false,
            share: true,
            may_share: false,
            aliases: None,
            copied: vec![],
            inner_changes: vec![],
            empties: vec![],
            defaults_at: vec![],
            default_dict,
            own_exits,
            other_keys: vec![],
            placed: HashSet::default(),
            share_placed: true,
            wants_callables: false,
            rest_places: HashSet::default(),
            rest_types: HashSet::default(),
            any_body_in: None,
            wants_names: false,
            late_none: HashSet::default(),
            outside: vec![],
            globals: vec![],
            diags: vec![],
            stack_base: stack_here(),
            stack_limit: stack_size / 4 * 3,
            module_insts: vec![],
            uncaught: None,
            raisers: vec![],
            close_files: None,
            at_end: None,
            widened: HashMap::default(),
            numbers: Default::default(),
            records: Default::default(),
            start_again: false,
            pass: 0,
            items: Default::default(),
            arg_names: HashMap::default(),
            changed_fields: Rc::default(),
            unmade: HashSet::default(),
            forms_known: HashMap::default(),
            left_out: HashSet::default(),
            made_before: HashSet::default(),
            shadows: vec![],
            valueless: HashSet::default(),
            fixed_globals: HashMap::default(),
            mixed_loop: false,
            apart: vec![],
            rebinds: vec![],
            open_rebinds: vec![],
            own_params: vec![],
            float_lists: vec![],
            joined: 0,
            super_at: None,
            itself_at: None,
            watch: None,
            wants_mix: Default::default(),
            kinds: HashMap::default(),
            any_kind: HashSet::default(),
            open_tests: HashSet::default(),
            loose_tests: HashSet::default(),
            mix_anyway: false,
            mixtures: HashMap::default(),
            copies: HashMap::default(),
            floats: HashMap::default(),
            read_in_fns: HashSet::default(),
            put_off: vec![],
            hopeless: HashSet::default(),
            open_code: vec![],
            idle: HashMap::default(),
            skipped: vec![],
            awake: HashSet::default(),
            sites: vec![],
            hints: HashMap::default(),
            outdated: false,
            arities: HashMap::default(),
            inst_acts: vec![],
            waiting: vec![],
            closing: false,
            cls: None,
            endless_defaults: HashSet::default(),
            asked_none: HashSet::default(),
            defaults: vec![],
            outer_defaults: vec![],
            nested: HashMap::default(),
        }
    }

    // ------------------------------------------------------------- basics

    pub fn cx(&mut self) -> &mut Ctx<'a> {
        &mut self.ctxs[self.cur]
    }
    pub fn cxr(&self) -> &Ctx<'a> {
        &self.ctxs[self.cur]
    }
    pub fn flow(&mut self) -> &mut Flow {
        &mut self.ctxs[self.cur].flow
    }
    pub fn frame(&mut self) -> &mut Frame {
        self.cx().env.frames.last_mut().expect("a frame")
    }

    pub fn diag(&mut self, d: Diag) {
        match self.ctxs.get_mut(self.cur) {
            Some(c) => c.diags.push(d),
            None => self.diags.push(d),
        }
    }

    /// Number of errors found in this function so far.
    fn mistakes(&self) -> usize {
        self.cxr().diags.iter().filter(|d| d.is_error()).count()
    }

    pub fn err(&mut self, span: Span, en: impl Into<String>, id: impl Into<String>) {
        self.diag(Diag::error(span, en, id));
    }

    pub fn show(&self, t: Ty) -> String {
        self.t.show(t)
    }

    pub fn stack_low(&self) -> bool {
        self.stack_base.abs_diff(stack_here()) > self.stack_limit
    }

    pub fn new_var(&mut self, name: &str, ty: Ty, span: Span, kind: VarKind) -> VarId {
        let owner = self.cx().env.frames.last().and_then(|f| f.lambda);
        let c = self.cx();
        c.vars.push(VarInfo { name: name.into(), ty, span, kind, owner, def: None, friends: vec![] });
        VarId(c.vars.len() as u32 - 1)
    }

    /// Declares a variable in the innermost block.
    pub fn declare(&mut self, name: &Name, ty: Ty, span: Span, kind: VarKind) -> VarId {
        let v = self.new_var(name, ty, span, kind);
        if self.cxr().skipping {
            self.valueless.insert(span);
        }
        self.frame().scopes.last_mut().expect("scope").insert(name.clone(), Binding::Var(v));
        v
    }

    /// New temporary with a value: the `Let` statement and a reference to it.
    pub fn temp(&mut self, name: &str, value: TExpr) -> (TStmt, TExpr) {
        let (ty, span) = (value.ty, value.span);
        let v = self.new_var(name, ty, span, VarKind::Temp);
        self.flow().set_var(v);
        (TStmt { kind: TS::Let(v, Some(value)), span }, TExpr::new(TK::Var(v), ty, span))
    }

    pub fn var_ty(&self, v: VarId) -> Ty {
        self.cxr().vars[v.ix()].ty
    }

    // ----------------------------------------------------- undo and restart

    pub(super) fn snapshot(&self) -> Snapshot {
        Snapshot {
            trail: self.t.mark(),
            insts: self.insts.len(),
            queue: self.queue.len(),
            lambdas: self.lambdas.len(),
            lam_log: self.lam_log.len(),
            pending: self.pending.clone(),
            constructed: self.constructed.len(),
            virt: self.virt.len(),
            needs: self.needs.len(),
            op_log: self.op_log.len(),
            nom_log: self.nom_log.len(),
            restarts: self.t.restarts.len(),
            dynamic: self.t.dynamic.len(),
            fns: self.d.fns.len(),
            put_off: self.put_off.len(),
            open_code: self.open_code.len(),
            skipped: self.skipped.len(),
            sites: self.sites.len(),
            vars_total: self.t.vars.len(),
            tables: self.tables.sizes(),
            globals: self.globals.len(),
            vars: self.ctxs.iter().map(|c| c.vars.len()).collect(),
        }
    }

    pub(super) fn rollback(&mut self, s: &Snapshot) {
        self.t.rollback(s.trail);
        for i in self.insts.drain(s.insts..) {
            if let Some(k) = i.key {
                self.keys.remove(&k);
            }
        }
        self.queue.truncate(s.queue);
        self.tables.truncate(s.tables);
        for l in self.lam_log.drain(s.lam_log..) {
            // Lambdas of functions further out go back to waiting.
            if l.ix() < s.lambdas {
                let l = &mut self.lambdas[l.ix()];
                l.state = LamState::Pending;
                l.diags.clear();
            }
        }
        self.lambdas.truncate(s.lambdas);
        self.pending = s.pending.clone();
        self.constructed.truncate(s.constructed);
        for v in self.virt.drain(s.virt..) {
            self.virt_known.remove(&(v.inst, v.class));
        }
        self.virt_places.truncate(s.virt);
        self.needs.truncate(s.needs);
        for k in self.op_log.drain(s.op_log..) {
            self.ops.remove(&k);
            self.failed_ops.remove(&k);
        }
        self.text_places.truncate(s.op_log);
        for d in self.nom_log.drain(s.nom_log..) {
            self.noms[d.0 as usize].pop();
        }
        self.t.restarts.truncate(s.restarts);
        self.t.dynamic.truncate(s.dynamic);
        self.d.fns.truncate(s.fns);
        self.inst_acts.truncate(s.insts);
        self.put_off.truncate(s.put_off);
        self.open_code.truncate(s.open_code);
        self.skipped.truncate(s.skipped);
        self.t.loose = !self.put_off.is_empty();
        self.sites.truncate(s.sites);
        self.d.globals.truncate(s.globals);
        self.globals.truncate(s.globals);
        for (c, n) in self.ctxs.iter_mut().zip(&s.vars) {
            c.vars.truncate(*n);
            c.versions.retain(|w| w.var.ix() < *n);
            c.versions.iter_mut().for_each(|w| w.undo(s.lambdas));
        }
    }

    // ----------------------------------------------------------- instances

    pub fn new_inst(&mut self, inst: Inst<'a>) -> InstId {
        let id = InstId(self.insts.len() as u32);
        if let Some(k) = &inst.key {
            self.keys.insert(k.clone(), id);
        }
        self.insts.push(inst);
        id
    }

    /// Checks the body of an instance, again and again until no int literal has to become a float
    /// and no use waits for a type that becomes known later.
    fn check_inst(&mut self, id: InstId) {
        let key = self.insts[id.ix()].key.clone();
        let mut promos = key.as_ref().and_then(|k| self.promo_cache.get(k)).cloned().unwrap_or_default();
        self.insts[id.ix()].state = InstState::Checking;
        let snap = self.snapshot();
        let ret = self.insts[id.ix()].ret;
        let mut rounds = late::Rounds::default();
        loop {
            if promos.ret_opt {
                let v = self.open_at((self.insts[id.ix()].trace, self.insts[id.ix()].at, u32::MAX));
                let v = self.t.optional(v);
                self.insts[id.ix()].ret = self.like_ret(ret, v);
            } else {
                self.insts[id.ix()].ret = ret;
            }
            self.share_cached_ret(id);
            self.insts[id.ix()].idle = false;
            let env = self.inst_env(id);
            let cur = self.cur;
            self.ctxs.push(Ctx {
                inst: id,
                env,
                vars: vec![],
                flow: Flow::default(),
                loops: vec![],
                next_loop: LoopCx::default(),
                alone: None,
                stmt_first: vec![],
                stmt_last: vec![],
                fixed: HashMap::default(),
                promos: promos.clone(),
                want_ret_opt: false,
                diags: vec![],
                code: Checked::Nothing,
                written: OnceCell::new(),
                init: None,
                caught: vec![],
                ended: vec![],
                handlers: vec![],
                called: None,
                miscounted: None,
                in_finally: false,
                quiet: false,
                skipping: false,
                tested: vec![],
                as_text: None,
                collecting: None,
                counters: HashSet::default(),
                result: None,
                versions: vec![],
                made: HashMap::default(),
                first_var: self.t.vars.len(),
                first_site: snap.sites,
                first_lam: self.lambdas.len(),
            });
            self.cur = self.ctxs.len() - 1;
            self.apply_early(&snap, &rounds);
            let (params, mut stmts) = self.inst_body(id);
            self.finish_lambdas();
            self.place_versions(&mut stmts);
            self.mark_tested(&mut stmts);
            let next = self.next_round(id, &snap, &mut rounds);
            self.default_literals(id);
            let Some(ctx) = self.ctxs.pop() else { return };
            self.cur = cur;
            let before = promos.lits.len() + promos.loops.len() + promos.dynamic.len();
            promos.loops.extend(ctx.promos.loops);
            for o in &self.t.restarts[snap.restarts..] {
                if o.owner == Owner::Inst(id.0) {
                    promos.lits.insert(o.span);
                }
            }
            for o in &self.t.dynamic[snap.dynamic..] {
                if o.owner == Owner::Inst(id.0) {
                    promos.dynamic.insert(o.span);
                }
            }
            if promos.lits.len() + promos.loops.len() + promos.dynamic.len() > before || (ctx.want_ret_opt && !promos.ret_opt) || !matches!(next, late::Next::Done) {
                promos.ret_opt |= ctx.want_ret_opt;
                self.rollback(&snap);
                if matches!(next, late::Next::Wait) {
                    self.insts[id.ix()].ret = ret;
                    self.insts[id.ix()].state = InstState::Queued;
                    self.waiting.push(id);
                    return;
                }
                continue;
            }
            if let Some(k) = key {
                if !promos.lits.is_empty() || !promos.loops.is_empty() || !promos.dynamic.is_empty() || promos.ret_opt {
                    self.promo_cache.insert(k, promos);
                }
            }
            let inst = &mut self.insts[id.ix()];
            inst.body = Some(Body { vars: ctx.vars, params, stmts });
            inst.diags = ctx.diags;
            inst.state = InstState::Done;
            break;
        }
    }

    /// `f.raw` and the function with `@cache` that calls it have one result type, which recursive
    /// calls inside `f.raw` need to know.
    fn share_cached_ret(&mut self, id: InstId) {
        let inst = &self.insts[id.ix()];
        let Some(p) = inst.parent.map(|p| &self.insts[p.ix()]) else { return };
        if let (InstKind::Fn(raw), InstKind::Fn(f)) = (&inst.kind, &p.kind) {
            let own = self.d.func(*raw).name().strip_prefix(&**self.d.func(*f).name()).is_some_and(|r| r == ".raw" || r.starts_with('@'));
            if own && self.d.func(*f).marks.cache {
                let (a, b) = (inst.ret, p.ret);
                self.t.unify(a, b);
            }
        }
    }

    fn inst_env(&mut self, id: InstId) -> Env {
        let inst = &self.insts[id.ix()];
        let (module, is_std, owner, nested) = match &inst.kind {
            InstKind::Fn(f) => {
                let d = self.d.func(*f);
                let owner = match d.owner {
                    FnOwner::Type(t) => Some(t),
                    _ => None,
                };
                (d.module, d.is_std, owner, d.nested.clone())
            }
            InstKind::Ctor { class, .. } => match self.t.get(*class) {
                TyK::Nom(d, _) => (self.d.ty(d).module, self.is_std_mod(self.d.ty(d).module), Some(d), None),
                _ => (crate::modules::PRELUDE, true, None, None),
            },
            InstKind::Module(m) => (*m, self.is_std_mod(*m), None, None),
        };
        let mut scope = HashMap::default();
        if let Some(n) = &nested {
            for (name, f) in &n.funcs {
                scope.insert(name.clone(), Binding::Fn(*f));
            }
        }
        let inst = &self.insts[id.ix()];
        let written = match inst.kind {
            InstKind::Fn(f) if !self.d.func(f).is_std => self.written_result(self.d.func(f).def.ret.as_ref()),
            _ => None,
        };
        let (gen, is_async) = match inst.kind {
            InstKind::Fn(f) => (self.yield_type(self.d.func(f).def.body.yields(), inst.ret), self.d.func(f).def.is_async),
            _ => (None, false),
        };
        let ret = if is_async && gen.is_none() { self.awaited_ret(inst.ret) } else { inst.ret };
        Env {
            module,
            is_std,
            generics: inst.generics.clone(),
            self_ty: inst.self_ty,
            owner,
            frames: vec![Frame {
                scopes: vec![scope],
                plain: Rc::default(),
                globals: HashSet::default(),
                lambda: None,
                ret: Ret { ty: ret, inferred: inst.ret_inferred, written, first: None, ended: None, gen, is_async, undecided: false },
            }],
        }
    }

    pub fn is_std_mod(&self, m: ModId) -> bool {
        self.loaded.mods[m.0 as usize].is_std
    }

    fn inst_body(&mut self, id: InstId) -> (Vec<VarId>, TBlock) {
        match self.insts[id.ix()].kind.clone() {
            InstKind::Fn(f) => self.fn_body(id, f),
            InstKind::Module(m) => {
                let body: &'a ast::Block = &self.loaded.mods[m.0 as usize].ast.body;
                self.cx().code = Checked::Module(body);
                (vec![], self.block(body))
            }
            InstKind::Ctor { class, init } => self.ctor_body(class, init),
        }
    }

    fn fn_body(&mut self, id: InstId, f: FnId) -> (Vec<VarId>, TBlock) {
        let decl = self.d.func(f);
        let def: &'a ast::FuncDef = decl.def;
        let is_init = &*def.name.name == "__init__" && decl.has_self();
        let types = self.insts[id.ix()].params.clone();
        let names: Vec<Name> = def.params.iter().map(|p| p.name.name.clone()).collect();
        self.cx().code = Checked::Function(&def.body);
        self.frame().plain = Rc::new(scan::function_locals(&def.body, &names));
        let is_struct_init = is_init && !self.is_class(types[0]);
        let mut params = vec![];
        for (i, (p, ty)) in def.params.iter().zip(types).enumerate() {
            let v = self.declare(&p.name.name, ty, p.name.span, VarKind::Param);
            // The `self` of a struct is put together from its fields at the end.
            if i > 0 || !is_struct_init {
                self.flow().set_var(v);
                params.push(v);
            }
        }
        if self.d.func(f).marks.cache {
            let g = GlobId(self.globals.len() as u32);
            let (module, name): (_, Name) = (self.d.func(f).module, format!("{}.cache", def.name.name).into());
            self.d.globals.push(GlobDecl {
                module,
                name: name.clone(),
                span: def.name.span,
                is_const: false,
                ty: None,
                value: None,
                assigned_in_funcs: true,
            });
            let (k, v) = (self.t.fresh(), self.t.fresh());
            let counted = if self.d.func(f).marks.counted { self.d.scopes[0].get("__Cache").and_then(|e| e.ty) } else { None };
            let ty = match counted {
                Some(d) => {
                    let ty = self.t.mk(TyK::Nom(d, Rc::from([k, v])));
                    self.t.optional(ty)
                }
                None => self.t.dict(k, v),
            };
            self.globals.push(GlobState { ty, literal: None });
            // The library fills it itself (`std/copy.wr`).
            let own = self.d.func(f).is_std;
            self.frame().scopes[0].insert(if own { "__cache".into() } else { name }, Binding::Glob(g));
            for (v, p) in params.clone().into_iter().zip(def.params.iter()) {
                let ty = self.cxr().vars[v.ix()].ty;
                if own {
                    continue;
                }
                if !matches!(self.kind(ty), TyK::List(_) | TyK::Dict(..) | TyK::Set(_)) {
                    self.need(Op::Hash, ty, p.name.span);
                    continue;
                }
                let (n, shown) = (&def.name.name, self.show(ty));
                self.t.unify(k, ERROR);
                self.diag(
                    Diag::error(
                        p.name.span,
                        format!("the results of `{n}` cannot be remembered: `{}` is `{shown}`, which can change", p.name.name),
                        format!("hasil `{n}` tidak bisa diingat: `{}` bertipe `{shown}`, yang bisa berubah", p.name.name),
                    )
                    .help("pass a tuple, a number or a text", "berikan tuple, angka, atau teks"),
                );
            }
        }
        let mut start = vec![];
        self.none_later(def, &params, &mut start);
        if is_init {
            // The fields that this class and those above it have.
            let class = match self.d.func(f).owner {
                FnOwner::Type(d) => self.in_line(self.insts[id.ix()].params[0], d),
                _ => None,
            };
            let class = class.unwrap_or(self.insts[id.ix()].params[0]);
            let mut struct_fields = None;
            if is_struct_init {
                let mut vars = vec![];
                for (i, (name, t)) in self.fields(class).into_iter().enumerate() {
                    let v = self.new_var(&name, t, def.name.span, VarKind::Temp);
                    self.flow().set_var(v);
                    let value = self.field_default(class, i as u32).unwrap_or(TExpr::new(TK::Zero, t, def.name.span));
                    start.push(TStmt { kind: TS::Let(v, Some(value)), span: def.name.span });
                    vars.push(v);
                }
                struct_fields = Some(vars);
            }
            self.cx().init = Some(InitCx { class, escapes: vec![], early: vec![], leaks: false, struct_fields });
        }
        let mut body = self.block(&def.body);
        body = self.known_to_loop(body, def);
        body.splice(0..0, start);
        let falls = !self.cxr().flow.dead;
        if is_init {
            if falls {
                self.init_exit(def.name.span);
                if is_struct_init {
                    let value = self.struct_self(def.name.span);
                    body.push(TStmt { kind: TS::Return(value), span: def.name.span });
                }
            }
            let init = self.cx().init.take();
            if let Some(i) = init {
                self.insts[id.ix()].leaks_self = i.leaks;
                let blank = self.check_init_uses(&i);
                if let (false, Some(me)) = (blank.is_empty(), params.first()) {
                    let me = TExpr::new(TK::Var(*me), i.class, def.name.span);
                    body.splice(0..0, self.blank_fields(blank, me));
                }
            }
            return (params, body);
        }
        let ret = self.cxr().env.frames[0].ret.clone();
        if ret.gen.is_some() {
            return (params, body);
        }
        self.insts[id.ix()].only_raises = !falls && ret.first.is_none();
        if falls {
            if classes::is_empty(def) && self.is_abstract(f) && *self.t.kind_ref(ret.ty) != TyK::Unit {
                // `def area(self): pass` in a base class without objects: only the methods that override it have a result.
                let at = def.name.span;
                let text = format!("{} returns a value only in the subclasses", self.d.func(f).name());
                let error = self.construct_std("NotImplementedError", vec![TExpr::new(TK::Str(text.into()), STR, at)], at);
                body.push(TStmt { kind: TS::Raise(error), span: at });
                self.insts[id.ix()].never_returns = true;
            } else if self.strict && self.is_abstract(f) && *self.t.kind_ref(ret.ty) != TyK::Unit {
                self.diag(
                    Diag::error(
                        def.name.span,
                        format!("`{}` returns nothing here, but a method that overrides it returns a value", def.name.name),
                        format!("`{}` tidak mengembalikan nilai di sini, padahal metode penggantinya mengembalikan nilai", def.name.name),
                    )
                    .help(
                        "end it with `raise NotImplementedError()` or return a value",
                        "akhiri dengan `raise NotImplementedError()` atau kembalikan sebuah nilai",
                    ),
                );
            } else {
                self.fall_off(&mut body, &def.name.name, def.name.span, &ret);
            }
        } else if !scan_has_return(&def.body) {
            self.insts[id.ix()].never_returns = true;
        } else if self.insts[id.ix()].only_raises && self.is_hook(id) {
            // `return getattr(self.target, name)`, and the target has nothing of that name.
            self.insts[id.ix()].never_returns = true;
        }
        (params, body)
    }

    /// Parameters that need a variable of their own: a float (or a complex number) where the call gives an int, see `grows_to_float`, and
    /// `while node: node = node.next` where `node` is a parameter without a type: the function gets
    /// a node, but needs a variable that can be none.
    fn none_later(&mut self, def: &'a ast::FuncDef, params: &[VarId], out: &mut TBlock) {
        for p in def.params.iter().filter(|p| p.ty.is_none()) {
            let (name, at) = (&p.name.name, p.name.span);
            let Some(v) = params.iter().copied().find(|v| self.cxr().vars[v.ix()].span == at) else { continue };
            let ty = self.var_ty(v);
            let complex = if self.cxr().promos.dynamic.contains(&at) { self.complex_type() } else { None };
            if let Some(wide) = complex.or(self.cxr().promos.lits.contains(&at).then_some(FLOAT)) {
                let x = self.coerce(TExpr::new(TK::Var(v), ty, at), wide, &Why::Value);
                let v = self.declare(name, wide, at, VarKind::Block);
                self.flow().set_var(v);
                out.push(TStmt { kind: TS::Let(v, Some(x)), span: at });
                continue;
            }
            if !self.cxr().writes().names.contains_key(name) || !self.may_be_none(name, ty) || self.t.root(ty).is_some() {
                continue;
            }
            if !matches!(self.t.kind_ref(ty), TyK::Optional(_) | TyK::NoneT | TyK::Error) {
                let own = self.open(at, 0);
                let x = self.coerce(TExpr::new(TK::Var(v), ty, at), own, &Why::Value);
                let v = self.declare(name, own, at, VarKind::Block);
                self.flow().set_var(v);
                self.renarrow(&TExpr::new(TK::Var(v), own, at), ty);
                out.push(TStmt { kind: TS::Let(v, Some(x)), span: at });
            }
        }
    }

    /// A variable without a declared type can be none as soon as one of its values can; with `--strict` only if the
    /// function tests it for none somewhere.
    pub(super) fn may_be_none(&self, name: &str, ty: Ty) -> bool {
        if !self.strict && !self.cxr().env.is_std {
            return true;
        }
        let w = self.cxr().writes();
        w.none_tests.contains(name) || w.conditions.contains(name) && self.is_class(ty)
    }

    /// The end of a body can be reached: fine without a result or with an optional one.
    pub fn fall_off(&mut self, body: &mut TBlock, name: &str, at: Span, ret: &Ret) {
        let rt = self.concrete(ret.ty);
        match self.t.get(rt) {
            TyK::Unit | TyK::Error => {}
            TyK::Optional(_) => {
                body.push(TStmt { kind: TS::Return(Some(TExpr::new(TK::None, rt, at))), span: at });
            }
            // As in Python an `__exit__` without an answer lets the error go on.
            TyK::Bool if matches!(name, "__exit__" | "__aexit__") => {
                body.push(TStmt { kind: TS::Return(Some(exprs::boolean(false, at))), span: at });
            }
            _ if !self.strict && ret.inferred && self.cxr().env.frames.len() == 1 && !self.cxr().env.is_std => {
                // The function is checked again with an optional result.
                self.cx().want_ret_opt = true;
            }
            // So is one inside another function.
            _ if !self.strict && ret.inferred && !self.cxr().env.is_std && self.widen(NONE_T, ret.ty, &Why::Return(name.into()), at) => {}
            _ => {
                let shown = self.show(rt);
                let mut d = Diag::error(
                    at,
                    format!("not every path of `{name}` returns a value (expected `{shown}`)"),
                    format!("tidak semua jalur `{name}` mengembalikan nilai (seharusnya `{shown}`)"),
                );
                if !self.strict && !ret.inferred && !self.cxr().env.is_std {
                    d.severity = Severity::Warning;
                    let want = self.python_name(rt);
                    let text = exprs::str_lit(&format!("{name}() must return {want}, not None"), at);
                    let error = self.construct_std("TypeError", vec![text], at);
                    body.push(TStmt { kind: TS::Raise(error), span: at });
                }
                d = if ret.inferred {
                    d.help(
                        "add a `return` at the end, or `return none` to make the result optional",
                        "tambahkan `return` di akhir, atau `return none` agar hasilnya opsional",
                    )
                } else {
                    let maybe = self.t.optional(rt);
                    let maybe = self.show(maybe);
                    d.help(
                        format!("add a `return` with a value at the end, or write `-> {maybe}` if there may be no result"),
                        format!("tambahkan `return` dengan nilai di akhir, atau tulis `-> {maybe}` jika hasilnya boleh tidak ada"),
                    )
                };
                if let Some(s) = ret.first {
                    d = d.note(s, "a value is returned here", "nilai dikembalikan di sini");
                }
                if let Some(s) = ret.ended {
                    d = d.note(
                        s,
                        "`__exit__` of this object may end an error of the block; then the code behind `with` goes on",
                        "`__exit__` objek ini bisa menghentikan galat di dalam blok; lalu kode setelah `with` berjalan terus",
                    );
                }
                self.diag(d);
            }
        }
    }

    /// Queues an instance, or checks it now when callers may depend on what its body fixes.
    pub fn schedule(&mut self, id: InstId, later: bool) {
        if later {
            self.queue.push(id);
        } else if self.stack_low() {
            let inst = &self.insts[id.ix()];
            let (name, at) = (inst.name.clone(), inst.at);
            self.err(
                at,
                format!("the calls are nested too deeply to compile `{name}`"),
                format!("pemanggilan bersarang terlalu dalam untuk mengompilasi `{name}`"),
            );
            self.insts[id.ix()].state = InstState::Done;
        } else {
            self.check_inst(id);
        }
    }

    // ------------------------------------------------------------- driver

    /// `class Node: pass`, which only stands for its subclasses. Should there be an object after all, see
    /// `mark_constructed`.
    fn find_unmade(&mut self) {
        let may_be = |t: &TypeDecl| !self.loaded.mods[t.module.0 as usize].is_std && t.kind == TypeKind::Class && !t.children.is_empty();
        let classes: Vec<usize> = (0..self.d.types.len()).filter(|i| may_be(&self.d.types[*i])).collect();
        if classes.is_empty() {
            return;
        }
        let mut used = HashSet::default();
        for m in &self.loaded.mods {
            match &m.facts {
                Some(f) => used.extend(f.used.iter().copied()),
                None => scan::used_names(&m.ast.body, &mut used),
            }
        }
        self.unknown_fns().for_each(|f| scan::used_names(&f.def.body, &mut used));
        let unmade = classes.into_iter().filter(|i| !used.contains(&self.d.types[*i].name)).map(|i| DeclId(i as u32));
        self.unmade = unmade.collect();
    }

    /// The functions of the program. What is asked about those of the library before they are used stands in the
    /// [`Facts`](scan::Facts) of their modules.
    fn unknown_fns(&self) -> impl Iterator<Item = &FnDecl<'a>> {
        self.d.fns.iter().filter(|f| f.nested.is_none() && self.loaded.mods[f.module.0 as usize].facts.is_none())
    }

    /// Checks the whole program. False when a literal that initialises a global or a field must be
    /// a float: then everything has to be done again with `global_promos`.
    pub fn run(&mut self) -> bool {
        if self.pass == 0 {
            let mut out = HashSet::default();
            for m in &self.loaded.mods {
                match &m.facts {
                    Some(f) => out.extend(f.changed.iter().copied()),
                    None => scan::changed_fields(&m.ast.body, false, &mut out),
                }
            }
            for f in self.unknown_fns().filter(|f| f.def.body.marks().has(Mark::ATTR)) {
                let init = f.owner != FnOwner::None && &**f.name() == "__init__";
                scan::changed_fields(&f.def.body, init, &mut out);
            }
            self.changed_fields = Rc::new(out);
            self.find_unmade();
        }
        for i in 0..self.d.globals.len() {
            let (ty, module) = (self.d.globals[i].ty, self.d.globals[i].module);
            let ty = match ty {
                Some(te) => self.lower_type_in(te, module, &[]),
                None => self.open(self.d.globals[i].span, 0),
            };
            self.globals.push(GlobState { ty, literal: None });
        }
        for i in 0..self.d.globals.len() {
            self.literal_const(GlobId(i as u32));
        }
        self.check_overrides();
        for m in 0..self.loaded.mods.len() {
            let m = ModId(m as u32);
            let id = self.new_inst(Inst {
                kind: InstKind::Module(m),
                key: None,
                name: self.loaded.mods[m.0 as usize].name.clone(),
                generics: vec![],
                self_ty: None,
                params: vec![],
                ret: UNIT,
                ret_inferred: false,
                state: InstState::Queued,
                body: None,
                diags: vec![],
                at: Span::default(),
                trace: self.trace_of(&["module", &m.0.to_string()], Span::default(), Span::default()),
                parent: None,
                generic: false,
                never_returns: false,
                only_raises: false,
                leaks_self: false,
                unset: vec![],
                idle: false,
                wider: vec![],
            });
            self.module_insts.push(id);
            self.check_inst(id);
        }
        if let Some(f) = self.prelude_fn("__uncaught") {
            let error = self.error_type();
            self.uncaught = Some(self.instantiate(f, None, vec![], vec![error], Span::default()));
        }
        for name in ["__raise_key", "__raise_index", "__raise_zero", "__raise_assert", "__raise_value", "__raise_type", "__raise_overflow", "__raise_runtime"] {
            if let Some(f) = self.prelude_fn(name) {
                let params = if name == "__raise_key" { vec![STR, BOOL] } else { vec![STR] };
                let i = self.instantiate(f, None, vec![], params, Span::default());
                self.raisers.push(i);
            }
        }
        let processes = self.loaded.mods.iter().position(|m| m.is_std && m.name == "_process");
        if let Some(f) = processes.and_then(|m| self.d.scopes[m].get("__at_end")?.funcs.first().copied()) {
            self.at_end = Some(self.instantiate(f, None, vec![], vec![], Span::default()));
        }
        self.drain(false);
        self.check_unused();
        self.drain(false);
        self.closing = true;
        self.drain(false);
        if let (true, Some(f)) = (self.opens_files(), self.prelude_fn("__close_files")) {
            self.close_files = Some(self.instantiate(f, None, vec![], vec![], Span::default()));
        }
        self.settle_open();
        self.drain(true);
        self.check_value_cycles();
        self.start_again |= self.held_more();
        !self.start_again && !self.t.restarts.iter().chain(&self.t.dynamic).any(|o| o.owner == Owner::Program)
    }

    fn opens_files(&self) -> bool {
        let files = ["File", "BinaryFile"].map(|n| self.d.scopes[0].get(n).and_then(|e| e.ty));
        let is_file = |t: Ty| matches!(self.t.kind_ref(t), TyK::Nom(d, _) if files.contains(&Some(*d)));
        self.insts.iter().any(|i| matches!(i.kind, InstKind::Ctor { class, .. } if is_file(class)))
    }

    /// Checks everything that was put off, until nothing is left. `last`: no type can be fixed by
    /// other code any more.
    pub fn drain(&mut self, last: bool) {
        let mut at = 0;
        loop {
            while at < self.queue.len() {
                let id = self.queue[at];
                at += 1;
                if self.insts[id.ix()].state == InstState::Queued {
                    self.check_inst(id);
                }
            }
            let (open, ready): (Vec<_>, Vec<_>) =
                std::mem::take(&mut self.needs).into_iter().partition(|n| self.t.has_vars(n.1));
            self.needs = open;
            let waiting = std::mem::take(&mut self.waiting);
            if !waiting.is_empty() {
                // The others may have told some types meanwhile.
                let before = waiting.len();
                waiting.into_iter().for_each(|i| self.check_inst(i));
                if self.waiting.len() < before {
                    self.needs.extend(ready);
                    continue;
                }
            }
            if ready.is_empty() {
                if !last || self.needs.is_empty() {
                    break;
                }
                self.close_types();
                continue;
            }
            for (op, ty, span) in ready {
                // Reported already
                let known = self.settle(ty);
                if self.told_keys.contains(&span) && self.failed_ops.contains(&(op, known)) {
                    continue;
                }
                self.need(op, ty, span);
            }
        }
        self.queue.clear();
        if last {
            self.close_types();
        }
    }

    /// The program makes objects of one `Box` only: then it is the one that `isinstance(x, Box)` finds.
    fn only_one(&mut self, test: Ty) -> bool {
        let Some(d) = self.d_of(test) else { return false };
        let made: Vec<Ty> = self.insts.iter().filter_map(|i| if let InstKind::Ctor { class, .. } = i.kind { Some(class) } else { None }).collect();
        let mut found = HashSet::default();
        for class in made {
            if let Some(t) = self.in_line(class, d) {
                let t = self.real_type(t);
                found.insert(self.t.zonk(t));
            }
        }
        matches!(found.into_iter().collect::<Vec<_>>()[..], [one] if !self.t.has_vars(one) && self.t.unify(test, one))
    }

    /// Whatever is still unknown was never used (elements of a list that stays empty): any type
    /// will do.
    fn close_types(&mut self) {
        let mut open: Vec<Ty> = self.open_tests.iter().copied().filter(|t| self.t.has_vars(*t)).collect();
        open.retain(|t| !self.only_one(*t));
        self.loose_tests.extend(open.iter().chain(&self.t.zonk_all(&open)));
        for v in 0..self.t.vars.len() {
            if self.t.vars[v].bound.is_none() {
                self.t.bind(v as u32, INT);
            }
        }
    }

    /// Gives variables a type that nothing has fixed: `xs = []` that stays empty.
    fn settle_open(&mut self) {
        let mut found: Vec<(Span, Ty)> = vec![];
        for inst in self.insts.iter().filter(|i| !self.is_std_inst(i)) {
            let vars = inst.body.iter().flat_map(|b| &b.vars);
            found.extend(vars.filter(|v| !matches!(v.kind, VarKind::Temp | VarKind::Param)).map(|v| (v.span, v.ty)));
        }
        found.extend(self.d.globals.iter().zip(&self.globals).map(|(g, s)| (g.span, s.ty)));
        found.retain(|(span, ty)| self.t.has_vars(*ty) && !self.t.has_error(*ty) && !self.valueless.contains(span));
        self.wake_skipped();
        let mut lits = vec![];
        for (_, ty) in found {
            let mut vars = vec![];
            self.t.free_vars(ty, &mut vars);
            if vars.iter().all(|v| !self.t.vars[*v as usize].origins.is_empty()) {
                lits.push(ty);
                continue;
            }
            // The variable never gets a value of that type, so any will do.
            for v in vars.into_iter().filter(|v| self.t.vars[*v as usize].bound.is_none()).collect::<Vec<_>>() {
                let v = self.t.mk(TyK::Var(v));
                self.t.unify(v, INT);
            }
        }
        for t in lits {
            self.settle(t);
        }
    }

    /// All diagnostics, each with the calls that led to it.
    pub fn report(&mut self) -> Vec<Diag> {
        let mut out = std::mem::take(&mut self.diags);
        for (g, span) in std::mem::take(&mut self.shadows) {
            if self.read_in_fns.contains(&g) {
                let decl = &self.d.globals[g.ix()];
                let name = &decl.name;
                out.push(
                    Diag::warning(
                        span,
                        format!("`{name}` is a new local variable here; the global `{name}` does not change"),
                        format!("`{name}` di sini adalah variabel lokal baru; `{name}` yang global tidak berubah"),
                    )
                    .note(decl.span, "the global variable", "variabel globalnya")
                    .help(
                        format!("write `global {name}` to change the global, or `var {name} = ...` if a new variable is meant"),
                        format!("tulis `global {name}` untuk mengubah yang global, atau `var {name} = ...` jika memang variabel baru"),
                    ),
                );
            }
        }
        for i in 0..self.insts.len() {
            for d in std::mem::take(&mut self.insts[i].diags) {
                let d = self.explain(d, InstId(i as u32));
                out.push(d);
            }
        }
        let mut mixtures: Vec<Diag> = std::mem::take(&mut self.mixtures).into_values().collect();
        mixtures.sort_by_key(|d| (d.span.file, d.span.lo));
        // One for every file will do.
        mixtures.dedup_by_key(|d| d.span.file);
        mixtures.extend(std::mem::take(&mut self.floats).into_values());
        mixtures.extend(std::mem::take(&mut self.copies).into_values());
        mixtures.sort_by_key(|d| (d.span.file, d.span.lo));
        out.extend(mixtures);
        let mut seen = HashSet::default();
        // A program for the wrong target misses every function of a module: one message is enough.
        let mut missing = HashSet::default();
        // So it is for a function that never ends, whichever of its calls was the one too many.
        let mut endless = HashSet::default();
        out.retain(|d| {
            let module = d.notes.first().filter(|n| self.is_std_span(n.0) && d.msg.en.contains("has no implementation for"));
            module.is_none_or(|n| missing.insert(n.0.file))
                && (!d.msg.en.ends_with(classes::ENDLESS) || endless.insert(d.msg.en.clone()))
                && seen.insert((d.span, d.msg.en.clone()))
        });
        out
    }

    fn is_std_inst(&self, i: &Inst) -> bool {
        match i.kind {
            InstKind::Fn(f) => self.d.func(f).is_std,
            InstKind::Module(m) => self.is_std_mod(m),
            InstKind::Ctor { .. } => true,
        }
    }

    fn is_std_span(&self, s: Span) -> bool {
        self.loaded.mods.iter().any(|m| m.is_std && m.ast.file == s.file)
    }

    fn explain(&self, mut d: Diag, id: InstId) -> Diag {
        let mut at = Some(id);
        if self.is_std_span(d.span) {
            // The user's mistake shows up inside the library: point at the user's call.
            while let Some(i) = at {
                let inst = &self.insts[i.ix()];
                if inst.parent.is_some() && !self.is_std_span(inst.at) {
                    let (en, id) = (d.msg.en.clone(), d.msg.id.clone());
                    let name = library_name(&inst.name);
                    let inner = d.span;
                    d.span = inst.at;
                    let optional = inst.params.iter().find(|t| matches!(self.t.kind_ref(**t), TyK::Optional(_)) && en.contains(&self.show(**t)));
                    if !d.is_error() && en.contains(MAY_BE_NONE) {
                        d.msg.en = format!("a value in `{name}` {MAY_BE_NONE}");
                        d.msg.id = format!("sebuah nilai di `{name}` mungkin kosong di sini");
                        d.help = None;
                        d = d.help(
                            "then this raises TypeError; test it first with `if x is not None:`, or use `x ?? default`",
                            "jika kosong, ini menimbulkan TypeError; periksa dulu dengan `jika x bukan kosong:`, atau pakai `x ?? bawaan`",
                        );
                    } else if let (Some(t), true) = (optional, names_optional(&en)) {
                        let shown = self.show(*t);
                        d.msg.en = format!("`{name}` does not work: this value may be none (`{shown}`)");
                        d.msg.id = format!("`{name}` tidak bisa dipakai: nilai ini mungkin kosong (`{shown}`)");
                        d = d.help(
                            "test it with `if x is not none` first, or use `x ?? default` or `x!`",
                            "periksa dulu dengan `if x is not none`, atau pakai `x ?? nilai_lain` atau `x!`",
                        );
                    } else if en.starts_with("`none` has no") {
                        d.msg.en = format!("`{name}` does not work: this value is always none");
                        d.msg.id = format!("`{name}` tidak bisa dipakai: nilai ini selalu kosong");
                    } else {
                        d.msg.en = format!("`{name}` does not work here: {en}");
                        d.msg.id = format!("`{name}` tidak bisa dipakai di sini: {id}");
                        d = d.note(inner, "inside the library", "di dalam pustaka");
                        if en.contains(" | Exception`") {
                            d = d.help(
                                "results of `gather` with `return_exceptions` may be errors; take the others out first: `[r for r in rs if not isinstance(r, Exception)]`",
                                "hasil `gather` dengan `return_exceptions` bisa berupa error; ambil dulu yang bukan: `[r for r in rs if not isinstance(r, Exception)]`",
                            );
                        }
                    }
                    at = inst.parent;
                    break;
                }
                at = inst.parent;
            }
        }
        let mut shown = 0;
        while let Some(i) = at {
            let inst = &self.insts[i.ix()];
            if inst.generic && inst.parent.is_some() && shown < 4 {
                let mut name = inst.name.clone();
                if let Some((end, _)) = name.char_indices().nth(200) {
                    name.replace_range(end.., "...");
                }
                d = d.note(
                    inst.at,
                    format!("while compiling `{name}`, called here"),
                    format!("saat mengompilasi `{name}`, dipanggil di sini"),
                );
                shown += 1;
            }
            at = inst.parent;
        }
        d
    }
}

/// The name under which a program calls a function of the library: `__map(f, xs)` is what `map(f, xs)` does in a loop.
fn library_name(name: &str) -> String {
    let (own, rest) = name.split_at(name.find('(').unwrap_or(name.len()));
    let public = match own {
        "__map" | "__filter" | "__enumerate" | "__zip" | "__iter" => &own[2..],
        "__iter_of" => "iter",
        "__minus_sum" => "sum",
        "__run_only" => "run",
        _ => own,
    };
    format!("{public}{rest}")
}

/// A type like `str?` in a message; `?` alone is a type that is not known.
fn names_optional(text: &str) -> bool {
    text.match_indices("?`").any(|(i, _)| !text[..i].ends_with([' ', '`', '(', '[']))
}

/// `return` occurs in the body.
pub(super) fn scan_has_return(b: &ast::Block) -> bool {
    b.iter().any(|s| matches!(s.kind, ast::StmtKind::Return(_)) || scan::child_blocks(s).any(scan_has_return))
}
